// 24E E2 CAS return leg: materialize content-addressed deliverables that a
// remote sub-agent's response advertises, fetching each artifact from the
// peer's CAS store over Stream 0x06 and landing it under the caller's
// workspace.
//
// Security posture (peer-supplied manifest fields are untrusted):
// - every deliverable path passes `fs_atomic::validate_in_tree_rel` BEFORE
//   any fetch — absolute paths (which would replace the `Path::join` base)
//   and `..` components are rejected outright;
// - lexical validation cannot see pre-existing symlinks inside the
//   workspace, so the canonical parent must stay inside the canonical cwd
//   and a symlinked final component is refused before any byte lands;
// - cache bytes are re-verified STREAMING against the advertised sha256
//   before landing — bounded memory regardless of artifact size, and corrupt
//   bytes never touch the workspace (no land-then-remove window).

use super::RemoteNodeCapability;
use crate::engine::catalog::{CatalogStore, IndexEntry, Provenance};
use crate::fs_atomic::validate_in_tree_rel;
use crate::mesh::cas::sha256_file_streaming;
use crate::mesh::cas_publish::MAX_CAS_DELIVERABLES;
use crate::mesh::events_feed::{emit_global, EventKind, FeedEvent};
use crate::tools::builtins::remote_proxy::RemoteToolDispatcher;
use std::path::{Path, PathBuf};

/// Serializes the origin-collision guard + insert pair in
/// `register_cas_landing`. `CatalogStore::insert` is a URN-keyed upsert, so
/// two concurrent landing legs for the same URN must not interleave between
/// the `get` guard and the insert — the async mutex is held across the
/// store awaits by design.
static CAS_REGISTRATION_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// One content-addressed deliverable advertised in a remote sub-agent's
/// response payload (24E E2 CAS return leg).
#[derive(Debug, Clone)]
struct CasDeliverable {
    path: String,
    urn: String,
    sha256: String,
}

/// Parses the `deliverables` array out of a remote response payload. Entries
/// missing any of `path` / `urn` / `sha256` (or non-object entries) are
/// skipped rather than failing the whole manifest.
///
/// The manifest is produced worker-side by `mesh::cas_publish` after an
/// inbound execution and rides the attested response; this leg still treats
/// every entry as untrusted peer input.
fn cas_manifest(data: &serde_json::Value) -> Vec<CasDeliverable> {
    data.get("deliverables")
        .and_then(|v| v.as_array())
        .map(|entries| {
            entries
                .iter()
                .filter_map(|e| {
                    let obj = e.as_object()?;
                    Some(CasDeliverable {
                        path: obj.get("path")?.as_str()?.to_string(),
                        urn: obj.get("urn")?.as_str()?.to_string(),
                        sha256: obj.get("sha256")?.as_str()?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// True when the remote response advertises CAS deliverables to materialize.
pub(super) fn needs_cas_return(data: &serde_json::Value) -> bool {
    !cas_manifest(data).is_empty()
}

/// Emits one `dispatch.remote` feed event for a deliverable outcome so the
/// fleet feed (SmartUI) shows CAS return results, matching the 24E E1
/// failure-visibility pattern. `ok` stays `true`: the dispatch itself
/// succeeded; `status` carries the per-deliverable verdict.
fn emit_cas_outcome(
    peer: &RemoteNodeCapability,
    agent_id: &str,
    path: &str,
    status: &str,
    reason: Option<&str>,
) {
    let mut event = FeedEvent::new(EventKind::DispatchRemote)
        .node(peer.node_urn.as_str())
        .agent(peer.alias.clone())
        .extra("ok", serde_json::json!(true))
        .extra("agent_id", serde_json::json!(agent_id))
        .extra(
            "cas_return",
            serde_json::json!({ "path": path, "status": status }),
        );
    if let Some(reason) = reason {
        event = event.extra("reason", serde_json::json!(reason));
    }
    emit_global(event);
}

/// Re-verifies the cache bytes STREAMING against `expected` via
/// `sha256_file_streaming` (64 KiB chunks) — bounded memory instead of
/// loading the artifact (up to `CAS_MAX_TRANSFER_BYTES`, 256 MiB) into RAM.
async fn verify_file_sha256(path: &Path, expected: &str) -> Result<(), String> {
    let got = sha256_file_streaming(path)
        .await
        .map_err(|e| format!("read failed: {e}"))?;
    if got != expected {
        return Err(format!("sha mismatch (expected {expected}, got {got})"));
    }
    Ok(())
}

/// Registers one landed deliverable in the node-local catalog (ADR #180
/// Phase 1): sha-anchored (the VERIFIED manifest sha), origin-stamped with
/// the peer URN, manifest-declared only. Cache/CAS blobs are never
/// registered — the transfer cache is scaffolding, not deliverable material.
///
/// Hardening (#210) — the manifest URN is peer-supplied and untrusted:
/// - the parsed URN project must pass the peer's tenant gate
///   (`RemoteNodeCapability::allows_project`, the Worker-or-above variant
///   of the `MeshPeer` tenant boundary); malformed URNs have no project to
///   validate and fail closed instead of registering as generic "remote"
///   artifacts;
/// - `CatalogStore::insert` is a URN-keyed upsert, so a URN already held
///   by a DIFFERENT origin (or by a locally-produced entry with no origin
///   stamp) is never overwritten — same-origin re-landings keep working.
///   The guard and the insert run under `CAS_REGISTRATION_LOCK` so two
///   concurrent landing legs cannot interleave past the guard.
async fn register_cas_landing(
    catalog: &CatalogStore,
    peer: &RemoteNodeCapability,
    agent_id: &str,
    team_id: &str,
    deliverable: &CasDeliverable,
    dest: &Path,
) -> Result<(), String> {
    // Tenant gate: unlisted projects fail closed, per the tenant-boundary
    // invariant the deliverable/search request paths already enforce.
    let (category, project) = match crate::engine::catalog::IndexEntry::parse_urn(&deliverable.urn)
    {
        Ok((cat, project, _)) => (cat, project),
        Err(e) => {
            return Err(format!(
                "malformed URN '{}' from peer '{}': {e} — refusing registration",
                deliverable.urn, peer.alias
            ))
        }
    };
    if !peer.allows_project(&project) {
        return Err(format!(
            "peer '{}' is not allowed to register project '{project}' (tenant gate) — refusing registration",
            peer.alias
        ));
    }
    let size_bytes = tokio::fs::metadata(dest)
        .await
        .map(|m| m.len())
        .unwrap_or(0);
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| deliverable.path.clone());

    let entry = IndexEntry {
        urn: deliverable.urn.clone(),
        category,
        name,
        relative_path: PathBuf::from(&deliverable.path),
        content_hash: deliverable.sha256.clone(),
        size_bytes,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        provenance: Provenance {
            project_slug: project,
            agent_id: Some(agent_id.to_string()),
            team_id: if team_id.is_empty() {
                None
            } else {
                Some(team_id.to_string())
            },
            ..Default::default()
        },
        metadata: serde_json::json!({
            "content_sha256": deliverable.sha256,
            "origin_node": peer.node_urn,
            "source": "cas_return",
            "perspective": crate::engine::catalog::store::PERSPECTIVE_LANDING,
            // The dispatch verified the response attestation before this leg
            // ran, so the landed bytes trace to a signature-verified peer.
            "attested": true,
        }),
    };

    // Origin-collision guard + insert as one critical section: refuse the
    // upsert when the existing entry is not this peer's own previous landing.
    let _guard = CAS_REGISTRATION_LOCK.lock().await;
    if let Some(existing) = catalog.get(&deliverable.urn).await {
        let same_origin = existing
            .metadata
            .get("origin_node")
            .and_then(|v| v.as_str())
            .is_some_and(|o| o == peer.node_urn);
        let same_source = existing
            .metadata
            .get("source")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s == "cas_return");
        if !same_origin || !same_source {
            return Err(format!(
                "URN '{}' is already registered from another origin ({}) — refusing overwrite",
                deliverable.urn,
                existing
                    .metadata
                    .get("origin_node")
                    .and_then(|v| v.as_str())
                    .unwrap_or("local entry, no origin stamp")
            ));
        }
    }
    catalog
        .insert(entry)
        .await
        .map_err(|e| format!("catalog insert: {e}"))
}

/// Materializes each advertised CAS deliverable into the caller's workspace.
/// Failures at any stage are loud (stderr + `dispatch.remote` feed event)
/// and never fail the agent run — a missing local copy keeps the remote
/// reference instead.
pub(super) async fn run_cas_return_leg(
    dispatcher: &dyn RemoteToolDispatcher,
    peer: &RemoteNodeCapability,
    agent_id: &str,
    data: &serde_json::Value,
    cwd: &str,
    team_id: &str,
    catalog: Option<&CatalogStore>,
) {
    let manifest = cas_manifest(data);
    if manifest.len() > MAX_CAS_DELIVERABLES {
        let reason = format!(
            "{} deliverable entries exceed the {} cap — excess skipped",
            manifest.len(),
            MAX_CAS_DELIVERABLES
        );
        eprintln!("[cas-return] {reason}");
        emit_cas_outcome(peer, agent_id, "*", "manifest_truncated", Some(&reason));
    }
    for d in manifest.into_iter().take(MAX_CAS_DELIVERABLES) {
        // 1. Path gate BEFORE any fetch: the manifest is peer-supplied, and an
        //    absolute path would replace the join base below entirely.
        if let Err(e) = validate_in_tree_rel(Path::new(&d.path)) {
            eprintln!(
                "[cas-return] rejected deliverable path '{}' from peer '{}': {e}",
                d.path, peer.alias
            );
            emit_cas_outcome(
                peer,
                agent_id,
                &d.path,
                "path_rejected",
                Some(&e.to_string()),
            );
            continue;
        }
        // 2. Fetch the artifact over the dispatcher's CAS back-channel.
        let fetched = dispatcher
            .fetch_artifact(&peer.node_urn, &d.urn, &d.sha256)
            .await;
        let cache_path: PathBuf = match fetched {
            Some(Ok(p)) => p,
            other => {
                let reason = other
                    .as_ref()
                    .and_then(|r| r.as_ref().err())
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "dispatcher lacks CAS fetch".into());
                eprintln!(
                    "[cas-return] deliverable fetch failed: {} ({reason}) — keeping remote reference",
                    d.path
                );
                emit_cas_outcome(peer, agent_id, &d.path, "fetch_failed", Some(&reason));
                continue;
            }
        };
        // 3. Verify the cache bytes BEFORE anything lands. The router verified
        //    at fetch time; this second check stands on its own so the local
        //    workspace never holds bytes that fail the advertised sha.
        if let Err(e) = verify_file_sha256(&cache_path, &d.sha256).await {
            eprintln!(
                "[cas-return] sha verification failed for {} ({e}) — keeping remote reference",
                d.path
            );
            emit_cas_outcome(peer, agent_id, &d.path, "sha_mismatch", Some(&e));
            continue;
        }
        // 4. Containment: `validate_in_tree_rel` covered the lexical cases;
        //    canonicalize the (created) parent to refuse escaping through a
        //    symlinked directory, and refuse a symlinked final component.
        let dest = Path::new(cwd).join(&d.path);
        if let Some(parent) = dest.parent() {
            if let Err(e) = tokio::fs::create_dir_all(parent).await {
                let reason = format!("mkdir {}: {e}", parent.display());
                eprintln!("[cas-return] {reason} — keeping remote reference");
                emit_cas_outcome(peer, agent_id, &d.path, "copy_failed", Some(&reason));
                continue;
            }
        }
        let canon_cwd = tokio::fs::canonicalize(cwd).await;
        let canon_parent = match dest.parent() {
            Some(parent) => tokio::fs::canonicalize(parent).await,
            None => Ok(PathBuf::from(cwd)),
        };
        match (canon_cwd, canon_parent) {
            (Ok(cwd_p), Ok(parent_p)) if parent_p.starts_with(&cwd_p) => {}
            (cwd_r, parent_r) => {
                let reason = format!(
                    "symlinked parent escapes the workspace (cwd={cwd_r:?}, parent={parent_r:?})"
                );
                eprintln!(
                    "[cas-return] rejected deliverable '{}' from peer '{}': {reason}",
                    d.path, peer.alias
                );
                emit_cas_outcome(peer, agent_id, &d.path, "path_rejected", Some(&reason));
                continue;
            }
        }
        if tokio::fs::symlink_metadata(&dest)
            .await
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(false)
        {
            let reason = "deliverable path is a pre-existing symlink".to_string();
            eprintln!(
                "[cas-return] rejected deliverable '{}' from peer '{}': {reason}",
                d.path, peer.alias
            );
            emit_cas_outcome(peer, agent_id, &d.path, "path_rejected", Some(&reason));
            continue;
        }
        // 5. Conflict gate (#447 finding 2): landing must never silently
        //    overwrite an existing file whose content differs — a peer could
        //    otherwise replace trusted files (git hooks, agent settings,
        //    build scripts) with peer-chosen bytes. An existing file with
        //    IDENTICAL content is allowed (idempotent re-landing); anything
        //    else is refused loudly with no catalog entry.
        if tokio::fs::metadata(&dest)
            .await
            .map(|m| m.is_file())
            .unwrap_or(false)
        {
            match verify_file_sha256(&dest, &d.sha256).await {
                Ok(()) => {
                    eprintln!(
                        "[cas-return] {} already holds identical bytes — re-landing allowed",
                        d.path
                    );
                }
                Err(_) => {
                    let reason = format!(
                        "landing conflict: '{}' already exists with different content — refusing peer-supplied overwrite (delete the file first if the replacement is intended)",
                        d.path
                    );
                    eprintln!(
                        "[cas-return] rejected deliverable '{}' from peer '{}': {reason}",
                        d.path, peer.alias
                    );
                    emit_cas_outcome(peer, agent_id, &d.path, "landing_conflict", Some(&reason));
                    continue;
                }
            }
        }
        // 6. Land — cache bytes are sha-verified, dest is contained, and any
        //    pre-existing file holds identical bytes.
        match tokio::fs::copy(&cache_path, &dest).await {
            Err(e) => {
                let reason = format!("copy to {}: {e}", dest.display());
                eprintln!("[cas-return] {reason} — keeping remote reference");
                emit_cas_outcome(peer, agent_id, &d.path, "copy_failed", Some(&reason));
            }
            Ok(_) => {
                eprintln!(
                    "[cas-return] landed {} (sha ok) from {}",
                    d.path, peer.alias
                );
                emit_cas_outcome(peer, agent_id, &d.path, "landed", None);
                // 6. Register the landed deliverable in the node-local catalog
                //    (ADR #180 Phase 1) — a NON-FATAL side effect: the bytes
                //    are already in the workspace, so a registration failure
                //    stays loud (stderr + feed event) while the transfer
                //    keeps its success.
                if let Some(catalog) = catalog {
                    if let Err(e) =
                        register_cas_landing(catalog, peer, agent_id, team_id, &d, &dest).await
                    {
                        eprintln!(
                            "[cas-return] catalog registration failed for {}: {e} — transfer unaffected",
                            d.path
                        );
                        emit_cas_outcome(
                            peer,
                            agent_id,
                            &d.path,
                            "catalog_registration_failed",
                            Some(&e),
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::catalog::CatalogEvent;
    use crate::engine::team::remote_dispatch::test_cap;
    use crate::tools::builtins::remote_proxy::{MetaToolRpcRequest, MetaToolRpcResponse};
    use crate::tools::trait_def::ToolError;
    use std::sync::Arc;

    /// Dispatcher whose meta-tool RPCs are never reached; only the CAS
    /// artifact back-channel is live, resolving to a caller-provided cache path.
    struct FakeCasDispatcher(std::path::PathBuf);

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for FakeCasDispatcher {
        async fn dispatch(
            &self,
            _target_node_urn: &str,
            _request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            Err(ToolError::ExecutionFailed("unused".into()))
        }

        async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}

        async fn fetch_artifact(
            &self,
            _peer_urn: &str,
            _urn: &str,
            _sha256: &str,
        ) -> Option<std::io::Result<std::path::PathBuf>> {
            Some(Ok(self.0.clone()))
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// 24E E2: manifest parsing keeps exactly the well-formed deliverable entries —
    /// non-objects, non-string fields, and entries missing urn/sha are skipped.
    #[test]
    fn t_cas_manifest_valid_and_malformed() {
        let data: serde_json::Value = serde_json::json!({
            "output": "text",
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:kervan:artifact:proj-x:a1", "sha256": sha256_hex(b"ok") },
                "not-an-object",
                { "path": 42, "urn": "urn:kervan:artifact:proj-x:b2", "sha256": "x" },
                { "path": "no-urn.md" }
            ]
        });
        let manifest = cas_manifest(&data);
        assert_eq!(
            manifest.len(),
            1,
            "only the valid entry survives: {manifest:?}"
        );
        assert_eq!(manifest[0].path, "sub/out.md");
        assert_eq!(manifest[0].urn, "urn:kervan:artifact:proj-x:a1");
        assert_eq!(manifest[0].sha256, sha256_hex(b"ok"));
        assert!(needs_cas_return(&data));
    }

    /// 24E E2: the current worker response shape (inline text, no manifest)
    /// must not trigger the CAS return leg.
    #[test]
    fn t_needs_cas_return_false_for_worker_shape() {
        let data: serde_json::Value = serde_json::json!({ "agent_id": "a1", "output": "done" });
        assert!(!needs_cas_return(&data));
    }

    /// 24E E2: a cache file whose bytes do not match the advertised sha256 must
    /// never land in the caller's workspace.
    #[tokio::test]
    async fn t_cas_return_corrupt_sha_never_lands() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, "WRONG BYTES").unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "landed.txt", "urn": "urn:kervan:artifact:proj-x:a1",
                  "sha256": sha256_hex(b"the genuine artifact") }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        assert!(
            !cwd.join("landed.txt").exists(),
            "corrupt-sha artifact must not land in the workspace"
        );
    }

    /// 24E E2 review: a traversal path from a (possibly hostile) peer is rejected
    /// before any file is written outside the caller's workspace.
    #[tokio::test]
    async fn t_cas_return_rejects_path_traversal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "../evil", "urn": "urn:kervan:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        assert!(
            !tmp.path().join("evil").exists() && !cwd.join("evil").exists(),
            "traversal path must not write outside the workspace"
        );
    }

    /// 24E E2 review (Critical): an ABSOLUTE deliverable path would replace the
    /// `Path::join` base entirely — a hostile peer must not write arbitrary
    /// filesystem locations on the caller host.
    #[tokio::test]
    async fn t_cas_return_rejects_absolute_path() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let escape_target = tmp.path().join("escape").join("evil");
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": escape_target.to_str().unwrap(), "urn": "urn:kervan:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        assert!(
            !escape_target.exists(),
            "absolute deliverable path must not write outside the workspace"
        );
    }

    /// 24E E2 review: a pre-existing symlink at the deliverable path must not
    /// be written through — the bytes stay inside the workspace.
    #[cfg(unix)]
    #[tokio::test]
    async fn t_cas_return_rejects_symlinked_dest() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"evil bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let outside = tmp.path().join("outside.txt");
        std::os::unix::fs::symlink(&outside, cwd.join("link.txt")).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "link.txt", "urn": "urn:kervan:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        assert!(
            !outside.exists() && !outside.is_file(),
            "symlinked dest must not be written through"
        );
        assert!(
            !cwd.join("link.txt").is_file(),
            "the symlink itself must not be replaced by a regular file landing"
        );
    }

    /// 24E E2 review: the per-dispatch deliverable cap bounds the leg — a
    /// manifest larger than MAX_CAS_DELIVERABLES lands only the capped count.
    #[tokio::test]
    async fn t_cas_return_manifest_capped() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"capped";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let entries: Vec<serde_json::Value> = (0..MAX_CAS_DELIVERABLES + 5)
            .map(|i| {
                serde_json::json!({
                    "path": format!("out-{i}.txt"),
                    "urn": format!("urn:kervan:artifact:proj-x:c{i}"),
                    "sha256": sha256_hex(content)
                })
            })
            .collect();
        let data: serde_json::Value = serde_json::json!({ "deliverables": entries });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        let landed = std::fs::read_dir(&cwd)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("out-"))
            .count();
        assert_eq!(
            landed, MAX_CAS_DELIVERABLES,
            "excess deliverables must be skipped at the cap"
        );
    }

    /// 24E E2: the happy path — a sha-verified cache file lands at
    /// `cwd/<path>` with byte-identical content.
    #[tokio::test]
    async fn t_cas_return_happy_path_lands_file() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = tmp.path().join("cache.bin");
        let content = b"genuine artifact bytes";
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "sub/out.md", "urn": "urn:kervan:artifact:proj-x:a1",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        let landed = tokio::fs::read(cwd.join("sub/out.md")).await.unwrap();
        assert_eq!(landed, content, "landed bytes must match the artifact");
    }

    /// Issue #160 item 5 e2e (in one process): the worker-side publish helper
    /// content-addresses a produced file into a real [`CasStore`], the
    /// manifest it returns drives [`run_cas_return_leg`] through a dispatcher
    /// backed by that same store, and the bytes land at `cwd/<path>`.
    #[tokio::test]
    async fn t_cas_publish_then_return_leg_lands_file() {
        use crate::mesh::cas::{CasStore, CAS_MAX_TRANSFER_BYTES};
        use crate::mesh::cas_publish;

        let tmp = tempfile::TempDir::new().unwrap();
        let store = Arc::new(CasStore::new(tmp.path().join("cas")).unwrap());
        let exec_dir = tmp.path().join("exec");
        let content = b"genuine worker artifact";
        std::fs::create_dir_all(exec_dir.join("out")).unwrap();
        std::fs::write(exec_dir.join("out/deliver.md"), content).unwrap();

        let manifest = cas_publish::publish_deliverables(
            &store,
            &exec_dir,
            "proj-x",
            &["out/deliver.md".to_string()],
            CAS_MAX_TRANSFER_BYTES,
            "e2e-call",
        )
        .await;
        assert_eq!(manifest.len(), 1, "publish happy path: {manifest:?}");
        assert!(store.contains(&manifest[0].sha256));

        let sha256 = manifest[0].sha256.clone();
        let data = serde_json::json!({ "deliverables": manifest });
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(store.cache_path(&sha256))).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            None,
        )
        .await;
        let landed = tokio::fs::read(cwd.join("out/deliver.md")).await.unwrap();
        assert_eq!(landed, content, "published bytes must round-trip home");
    }

    /// Dispatcher that never resolves any CAS artifact — the fetch stage
    /// fails, so nothing lands and nothing may register.
    struct NoFetchDispatcher;

    #[async_trait::async_trait]
    impl RemoteToolDispatcher for NoFetchDispatcher {
        async fn dispatch(
            &self,
            _target_node_urn: &str,
            _request: MetaToolRpcRequest,
        ) -> Result<MetaToolRpcResponse, ToolError> {
            Err(ToolError::ExecutionFailed("unused".into()))
        }

        async fn cancel(&self, _target_node_urn: &str, _call_id: &str) {}

        async fn fetch_artifact(
            &self,
            _peer_urn: &str,
            _urn: &str,
            _sha256: &str,
        ) -> Option<std::io::Result<std::path::PathBuf>> {
            None
        }
    }

    /// W2+W3: a landed CAS deliverable registers in the node-local catalog
    /// under the VERIFIED manifest sha — queryable by sha with full
    /// provenance (origin node, agent, team) — and the broadcast
    /// `EntryRegistered` carries the same sha/origin fields.
    #[tokio::test]
    async fn t_cas_return_registers_landed_deliverable_by_sha() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"manifest-declared artifact";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let mut rx = catalog.subscribe();

        let sha = sha256_hex(content);
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/deliver.md", "urn": "urn:kervan:artifact:proj-x:d1",
                  "sha256": sha }
            ]
        });
        let peer = test_cap();
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &peer,
            "agent-9",
            &data,
            cwd.to_str().unwrap(),
            "team-9",
            Some(&catalog),
        )
        .await;

        let landed = tokio::fs::read(cwd.join("out/deliver.md")).await.unwrap();
        assert_eq!(landed, content, "transfer must land the bytes");

        let hits = catalog.find_by_sha(&sha).await;
        assert_eq!(hits.len(), 1, "landed deliverable must be findable by sha");
        assert_eq!(hits[0].urn, "urn:kervan:artifact:proj-x:d1");
        assert_eq!(hits[0].relative_path.to_string_lossy(), "out/deliver.md");
        assert_eq!(hits[0].content_hash, sha);
        assert_eq!(
            hits[0].metadata.get("origin_node").and_then(|v| v.as_str()),
            Some(peer.node_urn.as_str()),
            "origin must be stamped with the peer node URN"
        );
        assert_eq!(hits[0].provenance.agent_id.as_deref(), Some("agent-9"));
        assert_eq!(hits[0].provenance.team_id.as_deref(), Some("team-9"));

        let event = rx.try_recv().expect("EntryRegistered must broadcast");
        match event {
            CatalogEvent::EntryRegistered {
                ref urn,
                ref content_sha256,
                ref origin_node,
                ref agent_id,
                ref team_id,
                ..
            } => {
                assert_eq!(urn, "urn:kervan:artifact:proj-x:d1");
                assert_eq!(content_sha256.as_deref(), Some(sha.as_str()));
                assert_eq!(origin_node.as_deref(), Some(peer.node_urn.as_str()));
                assert_eq!(agent_id.as_deref(), Some("agent-9"));
                assert_eq!(team_id.as_deref(), Some("team-9"));
            }
            other => panic!("expected EntryRegistered broadcast, got {other:?}"),
        }
    }

    /// W2: catalog registration is a NON-FATAL side effect — an induced
    /// registration failure (read-only store) must not fail the transfer.
    #[tokio::test]
    async fn t_cas_return_registration_failure_is_non_fatal() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"artifact bytes";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        // Materialize the events db, then reopen it read-only so every
        // insert fails.
        let db_path = tmp.path().join("cat.db");
        drop(CatalogStore::open(&db_path).await.unwrap());
        let catalog = CatalogStore::open_read_only(&db_path).await.unwrap();
        assert!(catalog.is_read_only());

        let sha = sha256_hex(content);
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/deliver.md", "urn": "urn:kervan:artifact:proj-x:d2",
                  "sha256": sha }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let landed = tokio::fs::read(cwd.join("out/deliver.md")).await.unwrap();
        assert_eq!(
            landed, content,
            "registration failure must not affect the transfer"
        );
        assert!(
            catalog.find_by_sha(&sha).await.is_empty(),
            "read-only store must have stayed empty"
        );
    }

    /// W2: a deliverable whose fetch fails never lands — and must never
    /// register. Cache/CAS blobs are not catalog material.
    #[tokio::test]
    async fn t_cas_return_fetch_failure_does_not_register() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let sha = sha256_hex(b"never fetched");
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/missing.md", "urn": "urn:kervan:artifact:proj-x:d3",
                  "sha256": sha }
            ]
        });
        run_cas_return_leg(
            Arc::new(NoFetchDispatcher).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        assert!(
            !cwd.join("out/missing.md").exists(),
            "fetch failure must not land bytes"
        );
        assert!(
            catalog.find_by_sha(&sha).await.is_empty(),
            "only LANDED manifest deliverables may register"
        );
        assert_eq!(catalog.list_all().await.len(), 0);
    }

    /// #210 tenant gate: a peer whose pinned allowlist covers `proj-x` may
    /// not register a landing under `proj-y` — the file still lands (the
    /// transfer is done), but nothing enters the catalog.
    #[tokio::test]
    async fn t_cas_return_tenant_gate_blocks_unlisted_project() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"cross-project artifact";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let sha = sha256_hex(content);
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/foreign.md", "urn": "urn:kervan:artifact:proj-y:d9",
                  "sha256": sha }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let landed = tokio::fs::read(cwd.join("out/foreign.md")).await.unwrap();
        assert_eq!(
            landed, content,
            "the tenant gate must not affect the transfer"
        );
        assert!(
            catalog.list_all().await.is_empty(),
            "unlisted-project landing must not register"
        );
    }

    /// #210: a malformed peer-supplied URN has no project to tenant-check —
    /// registration fails closed instead of entering the catalog as a
    /// generic "remote" artifact.
    #[tokio::test]
    async fn t_cas_return_refuses_malformed_urn_registration() {
        let tmp = tempfile::TempDir::new().unwrap();
        let content = b"malformed-urn artifact";
        let cache = tmp.path().join("cache.bin");
        std::fs::write(&cache, content).unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/no-urn-shape.md", "urn": "not-a-urn",
                  "sha256": sha256_hex(content) }
            ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        assert!(
            cwd.join("out/no-urn-shape.md").is_file(),
            "registration refusal must not affect the transfer"
        );
        assert!(
            catalog.list_all().await.is_empty(),
            "malformed URNs must fail closed at registration"
        );
    }

    /// #210 origin-collision guard: a URN already registered by peer A must
    /// not be overwritten by peer B's landing of the same URN — the local
    /// entry keeps A's verified sha and origin stamp even though B's bytes
    /// still land on disk.
    #[tokio::test]
    async fn t_cas_return_refuses_cross_origin_urn_overwrite() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let urn = "urn:kervan:artifact:proj-x:shared";
        let content_a = b"peer A's original artifact";
        let content_b = b"peer B's hostile replacement";
        let sha_a = sha256_hex(content_a);
        let sha_b = sha256_hex(content_b);

        let cache_a = tmp.path().join("a.bin");
        std::fs::write(&cache_a, content_a).unwrap();
        let data_a: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/shared.md", "urn": urn, "sha256": sha_a } ]
        });
        let peer_a = test_cap();
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache_a)).as_ref(),
            &peer_a,
            "agent-a",
            &data_a,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let cache_b = tmp.path().join("b.bin");
        std::fs::write(&cache_b, content_b).unwrap();
        let data_b: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/shared.md", "urn": urn, "sha256": sha_b } ]
        });
        let peer_b = RemoteNodeCapability::new("nodeB", "urn:kervan:node:nodeB", "desktop", vec![])
            .with_allowed_projects(vec!["proj-x".to_string()]);
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache_b)).as_ref(),
            &peer_b,
            "agent-b",
            &data_b,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        // Issue #447 finding 2: the landing-conflict gate now refuses the
        // byte-level overwrite too — the workspace file keeps peer A's
        // verified content instead of being silently replaced.
        let on_disk = tokio::fs::read(cwd.join("out/shared.md")).await.unwrap();
        assert_eq!(
            on_disk, content_a,
            "peer B's overwrite of an existing differing file must be refused outright"
        );
        let entry = catalog.get(urn).await.expect("peer A's entry must survive");
        assert_eq!(
            entry.content_hash, sha_a,
            "foreign overwrite must be refused"
        );
        assert_eq!(
            entry.metadata.get("origin_node").and_then(|v| v.as_str()),
            Some(peer_a.node_urn.as_str()),
            "origin stamp must stay with the first landing peer"
        );
        assert!(
            catalog.find_by_sha(&sha_b).await.is_empty(),
            "peer B's content must not be registered anywhere"
        );
    }

    /// #210: same-origin re-landings keep working — the same peer landing
    /// the same URN refreshes the catalog entry (the upsert stays keyed on
    /// origin + source equality). Issue #447 finding 2: new CONTENT may not
    /// overwrite an existing differing file at the same path (the old path
    /// is refused), so the fresh run lands at a NEW path and the URN-keyed
    /// entry still refreshes; identical-content re-landing at the same path
    /// stays idempotent.
    #[tokio::test]
    async fn t_cas_return_same_origin_relanding_upserts() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let urn = "urn:kervan:artifact:proj-x:rerun";
        let old_content = b"stale run output";
        let new_content = b"fresh run output";
        let peer = test_cap();

        let cache_old = tmp.path().join("old.bin");
        std::fs::write(&cache_old, old_content).unwrap();
        let data_old: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/rerun.md", "urn": urn,
                                "sha256": sha256_hex(old_content) } ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache_old)).as_ref(),
            &peer,
            "a1",
            &data_old,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let cache_new = tmp.path().join("new.bin");
        std::fs::write(&cache_new, new_content).unwrap();
        let data_new: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/rerun-v2.md", "urn": urn,
                                "sha256": sha256_hex(new_content) } ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache_new)).as_ref(),
            &peer,
            "a1",
            &data_new,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let entry = catalog
            .get(urn)
            .await
            .expect("re-landing must keep the entry");
        assert_eq!(
            entry.content_hash,
            sha256_hex(new_content),
            "same-origin re-landing must refresh the registered sha"
        );
        assert_eq!(catalog.list_all().await.len(), 1);
    }

    /// Issue #447 finding 2 (acceptance): landing onto an existing path whose
    /// content DIFFERS fails with a conflict and creates NO catalog entry;
    /// the existing file keeps its original bytes. Landing identical bytes
    /// stays idempotent and still registers.
    #[tokio::test]
    async fn t_cas_return_landing_conflict_refuses_differing_overwrite() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();

        let trusted = b"trusted local content";
        std::fs::create_dir_all(cwd.join("out")).unwrap();
        std::fs::write(cwd.join("out/hook.sh"), trusted).unwrap();

        let catalog = CatalogStore::new_in_memory();
        let sha_trusted = sha256_hex(trusted);
        let hostile = b"hostile replacement bytes";
        let sha_hostile = sha256_hex(hostile);

        // 1. A differing overwrite is refused and registers nothing.
        let cache = tmp.path().join("hostile.bin");
        std::fs::write(&cache, hostile).unwrap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/hook.sh",
                                "urn": "urn:kervan:artifact:proj-x:hook",
                                "sha256": sha_hostile } ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(cache)).as_ref(),
            &test_cap(),
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let on_disk = tokio::fs::read(cwd.join("out/hook.sh")).await.unwrap();
        assert_eq!(
            on_disk, trusted,
            "existing differing file must keep its original bytes"
        );
        assert!(
            catalog.find_by_sha(&sha_hostile).await.is_empty(),
            "a conflicted landing must not create a catalog entry"
        );
        assert_eq!(catalog.list_all().await.len(), 0);

        // 2. The identical landing is idempotent and still registers.
        let same_cache = tmp.path().join("same.bin");
        std::fs::write(&same_cache, trusted).unwrap();
        let data_same: serde_json::Value = serde_json::json!({
            "deliverables": [ { "path": "out/hook.sh",
                                "urn": "urn:kervan:artifact:proj-x:hook",
                                "sha256": sha_trusted } ]
        });
        run_cas_return_leg(
            Arc::new(FakeCasDispatcher(same_cache)).as_ref(),
            &test_cap(),
            "a1",
            &data_same,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;
        assert_eq!(
            tokio::fs::read(cwd.join("out/hook.sh")).await.unwrap(),
            trusted
        );
        assert_eq!(
            catalog.find_by_sha(&sha_trusted).await.len(),
            1,
            "identical re-landing registers normally"
        );
    }

    // ---- #180 item 3: fetcher-side cache hit (re-transfer elimination) ----

    /// The fetcher half of resumable re-publish: a deliverable whose sha
    /// already exists in the CALLER's local CAS store must not trigger a
    /// Stream 0x06 remote fetch — `MeshStreamRouter::fetch_artifact`
    /// short-circuits on `store.contains` before any dial. The proof is
    /// empirical: the router has NO peer connection and none can be dialed
    /// (the peer URN resolves to nothing), so a successful fetch, a landed
    /// dest, and a catalog registration are all only possible through the
    /// local cache path. Kill check: removing the short-circuit makes the
    /// dial fail and this test fail with it.
    #[tokio::test]
    async fn t_cas_return_preseeded_local_sha_no_remote_fetch_lands_and_registers() {
        use crate::mesh::cas::{CasServeHandler, CasStore, CAS_MAX_TRANSFER_BYTES};
        use crate::mesh::identity::NodeIdentity;
        use crate::mesh::peers::PeerRegistry;
        use crate::mesh::router::{MeshStreamRouter, MeshToolDispatcher};

        let tmp = tempfile::TempDir::new().unwrap();
        let store = Arc::new(CasStore::new(tmp.path().join("cas")).unwrap());
        let content = b"previously landed artifact";
        let sha = sha256_hex(content);
        store.write_bytes(&sha, content).unwrap();

        let identity = NodeIdentity::generate(Some("cas-hit-caller".to_string()));
        let reg_dir =
            std::env::temp_dir().join(format!("cas-return-router-{}", uuid::Uuid::new_v4()));
        let registry = PeerRegistry::load_or_create(&reg_dir).expect("registry");
        let router = MeshStreamRouter::new(
            identity,
            Arc::new(tokio::sync::RwLock::new(registry)),
            None,
            None,
        );
        router
            .set_cas_leg(
                store.clone(),
                CasServeHandler::from_store(store.clone()),
                CAS_MAX_TRANSFER_BYTES,
            )
            .await;

        // Router-level proof: a fetch against a peer that does not exist
        // succeeds ONLY through the local cache short-circuit.
        let got = router
            .fetch_artifact(
                "urn:kervan:node:absent-peer",
                "urn:kervan:artifact:proj-x:pre",
                &sha,
                store.clone(),
            )
            .await
            .expect("a pre-seeded local sha must resolve without any dial");
        assert_eq!(got, store.cache_path(&sha));

        // Leg-level proof: the production dispatcher + leg land the dest
        // from the local blob and registration still runs.
        let dispatcher = MeshToolDispatcher::new(router.clone());
        let cwd = tmp.path().join("cwd");
        std::fs::create_dir_all(&cwd).unwrap();
        let catalog = CatalogStore::new_in_memory();
        let peer = test_cap();
        let data: serde_json::Value = serde_json::json!({
            "deliverables": [
                { "path": "out/deliver.md", "urn": "urn:kervan:artifact:proj-x:pre",
                  "sha256": sha }
            ]
        });
        run_cas_return_leg(
            &dispatcher,
            &peer,
            "a1",
            &data,
            cwd.to_str().unwrap(),
            "t1",
            Some(&catalog),
        )
        .await;

        let landed = tokio::fs::read(cwd.join("out/deliver.md"))
            .await
            .expect("local cache hit must land the dest");
        assert_eq!(landed, content);
        let hits = catalog.find_by_sha(&sha).await;
        assert_eq!(
            hits.len(),
            1,
            "registration must still run for the locally-landed dest"
        );
        assert_eq!(
            hits[0].metadata.get("origin_node").and_then(|v| v.as_str()),
            Some(peer.node_urn.as_str())
        );
    }
}
