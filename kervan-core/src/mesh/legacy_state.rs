//! Legacy mesh state migration (Issues #97, #104).
//!
//! The only automatic source is the daemon-owned `<state_dir>/workspace/.kervan/`.
//! The process working directory is attacker-influenceable (it may be a cloned
//! repository), so it is never read for identity or peer material; it is only
//! probed for existence to warn the operator.
//!
//! Every source file must be a regular, non-symlink file owned by the daemon's
//! effective uid, not group/world-writable, and must parse as the expected schema.

use super::identity::NodeIdentity;
use super::peers::PeerRegistry;
use super::state::mesh_state_paths;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const IDENTITY_FILE: &str = "mesh_identity.json";

/// Validates the raw bytes of a legacy file against its expected schema.
type Validator = fn(&[u8]) -> io::Result<()>;

fn validate_identity(data: &[u8]) -> io::Result<()> {
    NodeIdentity::parse_persisted(data).map(|_| ())
}

fn validate_peers(data: &[u8]) -> io::Result<()> {
    PeerRegistry::parse_persisted(data).map(|_| ())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// Rejects symlinks, non-regular files, foreign owners, and group/world-writable entries.
fn assert_trusted_entry(path: &Path, must_be_dir: bool) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    let kind_ok = if must_be_dir {
        meta.file_type().is_dir()
    } else {
        meta.file_type().is_file()
    };
    if !kind_ok {
        return Err(invalid(
            "not a regular entry (symlinks and special files are rejected)",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions and cannot fail.
        let euid = unsafe { libc::geteuid() };
        if meta.uid() != euid {
            return Err(invalid("owned by a different user than the daemon"));
        }
        if meta.mode() & 0o022 != 0 {
            return Err(invalid("writable by group or other"));
        }
    }
    Ok(())
}

/// Reads, validates, and atomically writes `source` to `target` (mode applied before rename).
/// Returns `Ok(false)` when the target already exists or the source is absent.
#[cfg_attr(not(unix), allow(unused_variables))] // `mode` is a unix-only file mode
fn migrate_single_file(
    source: &Path,
    target: &Path,
    mode: u32,
    validate: Validator,
) -> io::Result<bool> {
    if target.exists() || fs::symlink_metadata(source).is_err() {
        return Ok(false);
    }
    assert_trusted_entry(source, false)?;
    let content = fs::read(source)?;
    validate(&content)?;

    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let tmp_path = target.with_extension(format!("tmp.{}", std::process::id()));
    fs::write(&tmp_path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))?;
    }
    fs::rename(&tmp_path, target)?;
    Ok(true)
}

/// Migrates legacy mesh state from the daemon-owned home workspace
/// (`<target_dir>/workspace/.kervan/`) when `target_dir` has no identity yet.
pub fn migrate_legacy_mesh_state(target_dir: &Path) {
    let legacy_workspace =
        crate::engine::session_persistence::default_home_workspace_dir_in(target_dir)
            .join(".kervan");
    migrate_legacy_mesh_state_with_candidates(target_dir, &[legacy_workspace]);
}

/// Warns (without importing) when an untrusted `<cwd>/.kervan/mesh_identity.json` exists
/// while the canonical state directory has no identity. Never logs file contents.
pub fn warn_unimported_cwd_identity(target_dir: &Path, cwd: &Path) {
    let (target_id, _) = mesh_state_paths(target_dir);
    let planted = cwd.join(".kervan").join(IDENTITY_FILE);
    if target_id.exists() || fs::symlink_metadata(&planted).is_err() {
        return;
    }
    crate::log_lifecycle!(
        warn,
        "[mesh] WARNING: found {} but did NOT import it (the working directory is not a trusted \
         source). To use it, inspect the file, copy it into {} and restart.",
        planted.display(),
        target_dir.display()
    );
}

/// Hermetic helper migrating from candidate directories. Only the first candidate holding
/// an identity file is considered; peers are taken from that same directory only, and only
/// after its identity migrated.
pub fn migrate_legacy_mesh_state_with_candidates(target_dir: &Path, candidates: &[PathBuf]) {
    let (target_id, target_peers) = mesh_state_paths(target_dir);
    if target_id.exists() {
        return;
    }

    for candidate in candidates {
        let legacy_id = candidate.join(IDENTITY_FILE);
        if fs::symlink_metadata(&legacy_id).is_err() {
            continue;
        }
        if let Err(e) = assert_trusted_entry(candidate, true) {
            crate::log_lifecycle!(
                warn,
                "[mesh] WARNING: skipped legacy state in {}: {}",
                candidate.display(),
                e
            );
            break;
        }

        match migrate_single_file(&legacy_id, &target_id, 0o600, validate_identity) {
            Ok(true) => crate::log_lifecycle!(
                info,
                "[mesh] Migrated legacy node identity from {} to {}",
                legacy_id.display(),
                target_id.display()
            ),
            Ok(false) => break,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[mesh] WARNING: skipped legacy identity {}: {}",
                    legacy_id.display(),
                    e
                );
                break;
            }
        }

        let legacy_peers = candidate.join("mesh_peers.json");
        match migrate_single_file(&legacy_peers, &target_peers, 0o600, validate_peers) {
            Ok(true) => crate::log_lifecycle!(
                info,
                "[mesh] Migrated legacy peer registry from {} to {}",
                legacy_peers.display(),
                target_peers.display()
            ),
            Ok(false) => {}
            Err(e) => crate::log_lifecycle!(
                warn,
                "[mesh] WARNING: skipped legacy peer registry {}: {}",
                legacy_peers.display(),
                e
            ),
        }
        break;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::peers::{MeshPeer, TrustTier};
    use tempfile::TempDir;

    fn private_dir(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        }
        dir
    }

    fn seed_valid_state(dir: &Path) -> NodeIdentity {
        let id =
            NodeIdentity::load_or_create(dir.join(IDENTITY_FILE), Some("legacy".into())).unwrap();
        let mut reg = PeerRegistry::load_or_create(dir.join("mesh_peers.json")).unwrap();
        reg.pin_peer(MeshPeer {
            node_id: "peer-1".into(),
            node_urn: "urn:kervan:node:peer-1".into(),
            alias: "peer".into(),
            public_key_base64: "AAAA".into(),
            endpoints: vec![],
            trust_tier: TrustTier::Director,
            allowed_projects: vec![],
            first_seen_at: 1,
            last_seen_at: 1,
            pinned_at: 1,
            last_seen_seq: 0,
        })
        .unwrap();
        id
    }

    #[test]
    fn migrates_identity_and_peers_from_trusted_source_once() {
        let root = TempDir::new().unwrap();
        let src = private_dir(root.path(), "src");
        let original = seed_valid_state(&src);
        let target = TempDir::new().unwrap();

        migrate_legacy_mesh_state_with_candidates(target.path(), std::slice::from_ref(&src));
        let (id_path, peers_path) = mesh_state_paths(target.path());
        let migrated = NodeIdentity::load_or_create(&id_path, None).unwrap();
        assert_eq!(migrated.node_id, original.node_id);
        assert_eq!(
            PeerRegistry::load_or_create(&peers_path)
                .unwrap()
                .list_peers()
                .len(),
            1
        );

        let before = fs::read(&id_path).unwrap();
        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        assert_eq!(fs::read(&id_path).unwrap(), before);
    }

    #[test]
    fn existing_canonical_identity_is_never_overwritten() {
        let root = TempDir::new().unwrap();
        let src = private_dir(root.path(), "src");
        seed_valid_state(&src);
        let target = TempDir::new().unwrap();
        let (id_path, _) = mesh_state_paths(target.path());
        fs::write(&id_path, b"existing").unwrap();

        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        assert_eq!(fs::read(&id_path).unwrap(), b"existing");
    }

    #[test]
    fn malformed_identity_is_skipped_and_peers_not_imported() {
        let root = TempDir::new().unwrap();
        let src = private_dir(root.path(), "src");
        seed_valid_state(&src);
        fs::write(src.join(IDENTITY_FILE), b"{\"id\":\"legacy-id\"}").unwrap();
        let target = TempDir::new().unwrap();

        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        let (id_path, peers_path) = mesh_state_paths(target.path());
        assert!(!id_path.exists());
        assert!(!peers_path.exists());
    }

    #[test]
    fn malformed_peers_are_skipped_but_valid_identity_migrates() {
        let root = TempDir::new().unwrap();
        let src = private_dir(root.path(), "src");
        seed_valid_state(&src);
        fs::write(src.join("mesh_peers.json"), b"[1,2,3]").unwrap();
        let target = TempDir::new().unwrap();

        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        let (id_path, peers_path) = mesh_state_paths(target.path());
        assert!(id_path.exists());
        assert!(!peers_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_identity_is_skipped() {
        let root = TempDir::new().unwrap();
        let real = private_dir(root.path(), "real");
        seed_valid_state(&real);
        let src = private_dir(root.path(), "src");
        std::os::unix::fs::symlink(real.join(IDENTITY_FILE), src.join(IDENTITY_FILE)).unwrap();
        let target = TempDir::new().unwrap();

        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        assert!(!mesh_state_paths(target.path()).0.exists());
    }

    #[cfg(unix)]
    #[test]
    fn world_writable_identity_or_directory_is_skipped() {
        use std::os::unix::fs::PermissionsExt;
        let root = TempDir::new().unwrap();
        let src = private_dir(root.path(), "src");
        seed_valid_state(&src);
        let file = src.join(IDENTITY_FILE);
        fs::set_permissions(&file, fs::Permissions::from_mode(0o666)).unwrap();
        let target = TempDir::new().unwrap();
        migrate_legacy_mesh_state_with_candidates(target.path(), std::slice::from_ref(&src));
        assert!(!mesh_state_paths(target.path()).0.exists());

        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o777)).unwrap();
        migrate_legacy_mesh_state_with_candidates(target.path(), &[src]);
        assert!(!mesh_state_paths(target.path()).0.exists());
    }

    #[test]
    fn warning_does_not_import_planted_cwd_state() {
        let cwd = TempDir::new().unwrap();
        let planted = private_dir(cwd.path(), ".kervan");
        seed_valid_state(&planted);
        let target = TempDir::new().unwrap();

        warn_unimported_cwd_identity(target.path(), cwd.path());
        migrate_legacy_mesh_state(target.path());
        let (id_path, peers_path) = mesh_state_paths(target.path());
        assert!(!id_path.exists());
        assert!(!peers_path.exists());
    }
}
