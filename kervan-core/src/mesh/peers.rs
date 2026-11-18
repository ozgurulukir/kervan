// Peer Registry, Key Pinning, and Trust Tiers (Plan 23A)
//
// Invariant: Zero-trust node registry. First-encounter peers are quarantined at the
// Consent Gate until operator approval. Pinned keys are persisted to ~/.kervan/mesh_peers.json.
// Subsequent connections authenticate automatically (zero-touch). Key changes fail closed.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Trust tier defining what operations a remote peer is authorized to perform.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TrustTier {
    /// Full management privileges (config, peer pairing, root DAGs).
    Admin,
    /// Can orchestrate and dispatch multi-agent teams.
    Director,
    /// Can execute assigned sub-agent tool tasks.
    #[default]
    Worker,
    /// Read-only telemetry and event subscriptions.
    Observer,
    /// Quarantined or revoked node. All RPCs fail closed.
    Untrusted,
}

impl std::str::FromStr for TrustTier {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "admin" => Ok(TrustTier::Admin),
            "director" => Ok(TrustTier::Director),
            "worker" => Ok(TrustTier::Worker),
            "observer" => Ok(TrustTier::Observer),
            "untrusted" | "blocked" => Ok(TrustTier::Untrusted),
            other => Err(format!(
                "Unknown trust tier '{other}'. Valid tiers: admin, director, worker, observer, untrusted"
            )),
        }
    }
}

impl std::fmt::Display for TrustTier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrustTier::Admin => write!(f, "admin"),
            TrustTier::Director => write!(f, "director"),
            TrustTier::Worker => write!(f, "worker"),
            TrustTier::Observer => write!(f, "observer"),
            TrustTier::Untrusted => write!(f, "untrusted"),
        }
    }
}

impl TrustTier {
    /// Total ordering used by every tier gate in the mesh: higher rank
    /// outranks lower. The mailbox delivery gate and the catalog fleet
    /// visibility gate (#208 W6) both compare through this single ranking so
    /// no parallel ordering can drift.
    pub fn rank(self) -> u8 {
        match self {
            TrustTier::Untrusted => 0,
            TrustTier::Observer => 1,
            TrustTier::Worker => 2,
            TrustTier::Director => 3,
            TrustTier::Admin => 4,
        }
    }
}

/// Metadata and cryptographic pinning record for a trusted mesh peer.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct MeshPeer {
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub public_key_base64: String,
    pub trust_tier: TrustTier,
    pub endpoints: Vec<String>,
    pub first_seen_at: u64,
    pub last_seen_at: u64,
    pub pinned_at: u64,
    pub allowed_projects: Vec<String>,
    #[serde(default)]
    pub last_seen_seq: u64,
}

impl MeshPeer {
    /// Checks whether this peer is authorized to access the given project slug.
    pub fn allows_project(&self, project: &str) -> bool {
        if self.trust_tier == TrustTier::Untrusted {
            return false;
        }
        if self.allowed_projects.iter().any(|p| p == "*") {
            return true;
        }
        self.allowed_projects
            .iter()
            .any(|p| p.eq_ignore_ascii_case(project))
    }
}

/// Verification outcome when authenticating a peer during handshake.
#[derive(Debug, PartialEq, Eq)]
pub enum PeerKeyStatus {
    /// Known peer whose presented key exactly matches the pinned record.
    PinnedMatch(MeshPeer),
    /// Never-before-seen peer. Must undergo First-Encounter Consent Gate.
    FirstEncounter,
    /// Peer alias or ID claimed, but presented key differs from pinned key (Tamper Alert).
    KeyMismatch {
        pinned_key_base64: String,
        presented_key_base64: String,
    },
}

/// Upper bound on endpoints stored per peer record (issue #446): discovery
/// and heartbeat updates can no longer grow the list without bound.
pub const MAX_PEER_ENDPOINTS: usize = 8;

/// A denylisted key binding (issue #445). Revocation is enforced by key, not
/// only by URN, so a blocked party cannot re-enter consent under a fresh
/// node id. Either field may be absent when only one key flavor was known at
/// block time; a record blocks whenever EITHER listed key matches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedKeyRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise_static_key_hex: Option<String>,
    pub blocked_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_node_id: Option<String>,
}

/// Sibling file persisting the key denylist next to `mesh_peers.json`.
const BLOCKED_KEYS_FILE_NAME: &str = "mesh_blocked_keys.json";

/// Registry of trusted mesh peers backed by `~/.kervan/mesh_peers.json`.
#[derive(Clone, Debug)]
pub struct PeerRegistry {
    path: PathBuf,
    peers: HashMap<String, MeshPeer>,
    last_mtime: Option<SystemTime>,
    blocked_keys: Vec<BlockedKeyRecord>,
}

/// Resolves the denylist file path sibling to a peer registry file.
pub fn blocked_keys_path(peer_registry_path: &Path) -> PathBuf {
    peer_registry_path.with_file_name(BLOCKED_KEYS_FILE_NAME)
}

impl PeerRegistry {
    /// Loads or creates an empty peer registry at the specified path.
    pub fn load_or_create<P: AsRef<Path>>(path: P) -> Result<Self, std::io::Error> {
        let p = path.as_ref().to_path_buf();
        let blocked_keys = load_blocked_keys(&blocked_keys_path(&p))?;
        if p.exists() {
            let metadata = fs::metadata(&p)?;
            let last_mtime = metadata.modified().ok();
            let data = fs::read(&p)?;
            let map = Self::parse_persisted(&data)?;
            Ok(Self {
                path: p,
                peers: map,
                last_mtime,
                blocked_keys,
            })
        } else {
            let mut reg = Self {
                path: p,
                peers: HashMap::new(),
                last_mtime: None,
                blocked_keys,
            };
            reg.save_to_disk()?;
            Ok(reg)
        }
    }

    /// Parses and validates the persisted `mesh_peers.json` byte format.
    ///
    /// Shared by [`Self::load_or_create`] and legacy-state migration.
    pub fn parse_persisted(data: &[u8]) -> Result<HashMap<String, MeshPeer>, std::io::Error> {
        serde_json::from_slice(data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    /// Verifies whether the presented public key matches a pinned record.
    pub fn verify_peer_key(&self, node_id: &str, presented_key_base64: &str) -> PeerKeyStatus {
        if let Some(peer) = self.peers.get(node_id) {
            if peer.public_key_base64 == presented_key_base64 {
                PeerKeyStatus::PinnedMatch(peer.clone())
            } else {
                PeerKeyStatus::KeyMismatch {
                    pinned_key_base64: peer.public_key_base64.clone(),
                    presented_key_base64: presented_key_base64.to_string(),
                }
            }
        } else {
            PeerKeyStatus::FirstEncounter
        }
    }

    /// Pins a newly approved peer and writes the registry to disk atomically.
    pub fn pin_peer(&mut self, mut peer: MeshPeer) -> Result<(), std::io::Error> {
        let now = now_secs();
        if peer.first_seen_at == 0 {
            peer.first_seen_at = now;
        }
        peer.last_seen_at = now;
        peer.pinned_at = now;
        self.peers.insert(peer.node_id.clone(), peer);
        self.save_to_disk()
    }

    /// Removes a pinned peer from the registry.
    pub fn unpin_peer(&mut self, node_id: &str) -> Result<bool, std::io::Error> {
        let removed = self.peers.remove(node_id).is_some();
        if removed {
            self.save_to_disk()?;
        }
        Ok(removed)
    }

    /// Looks up a peer by its 64-char hex node ID.
    pub fn get_peer(&self, node_id: &str) -> Option<&MeshPeer> {
        self.peers.get(node_id)
    }

    /// Exact-URN lookup for security-relevant resolution paths (issue #445):
    /// no alias fallback and no hex-prefix matching — only a byte-exact URN
    /// equality names a pinned record here.
    pub fn get_peer_by_urn(&self, node_urn: &str) -> Option<&MeshPeer> {
        self.peers.values().find(|p| p.node_urn == node_urn)
    }

    /// Looks up a peer by its human-readable alias.
    pub fn get_peer_by_alias(&self, alias: &str) -> Option<&MeshPeer> {
        self.peers.values().find(|p| p.alias == alias)
    }

    /// Resolves a peer by alias, URN, full hex ID, or partial hex prefix.
    pub fn find_peer(&self, query: &str) -> Option<&MeshPeer> {
        let q = query.trim();
        let stripped = q.strip_prefix("urn:kervan:node:").unwrap_or(q);

        // 1. Direct hex node ID match
        if let Some(peer) = self.peers.get(stripped) {
            return Some(peer);
        }
        // 2. Direct URN match
        if let Some(peer) = self.peers.values().find(|p| p.node_urn == q) {
            return Some(peer);
        }
        // 3. Case-insensitive alias match
        if let Some(peer) = self
            .peers
            .values()
            .find(|p| p.alias.eq_ignore_ascii_case(q))
        {
            return Some(peer);
        }
        // 4. Hex prefix match (minimum 8 chars)
        if stripped.len() >= 8 {
            if let Some(peer) = self
                .peers
                .values()
                .find(|p| p.node_id.starts_with(stripped))
            {
                return Some(peer);
            }
        }
        None
    }

    /// Resolves the node_id for a given query identifier.
    pub fn find_peer_id(&self, query: &str) -> Option<String> {
        self.find_peer(query).map(|p| p.node_id.clone())
    }

    /// Updates the last processed event sequence number for a peer (Plan 23C).
    pub fn update_peer_seq(&mut self, node_id: &str, seq: u64) -> Result<(), std::io::Error> {
        if let Some(peer) = self.peers.get_mut(node_id) {
            if seq > peer.last_seen_seq {
                peer.last_seen_seq = seq;
                self.save_to_disk()?;
            }
        }
        Ok(())
    }

    /// Marks a peer as Untrusted (blocked), revoking its access immediately.
    ///
    /// The peer's identity key is added to the key denylist (issue #445), and
    /// `noise_static_key_hex` — when captured from a live session — is
    /// recorded alongside it, so re-entry under a fresh node URN is denied
    /// at the handshake. The URN-tier block stays as before.
    pub fn block_peer(
        &mut self,
        query: &str,
        noise_static_key_hex: Option<&str>,
    ) -> Result<Option<MeshPeer>, std::io::Error> {
        let node_id = match self.find_peer_id(query) {
            Some(id) => id,
            None => return Ok(None),
        };
        if let Some(peer) = self.peers.get_mut(&node_id) {
            peer.trust_tier = TrustTier::Untrusted;
            self.blocked_keys.push(BlockedKeyRecord {
                identity_key_base64: Some(peer.public_key_base64.clone()),
                noise_static_key_hex: noise_static_key_hex.map(|s| s.to_string()),
                blocked_at: now_secs(),
                reason_node_id: Some(peer.node_id.clone()),
            });
            let updated = peer.clone();
            self.save_to_disk()?;
            self.save_blocked_keys()?;
            Ok(Some(updated))
        } else {
            Ok(None)
        }
    }

    /// Restores a peer's trust tier from Untrusted back to an authorized tier,
    /// removing the peer's key denylist records so re-pairing is possible.
    pub fn unblock_peer(
        &mut self,
        query: &str,
        tier: TrustTier,
    ) -> Result<Option<MeshPeer>, std::io::Error> {
        let node_id = match self.find_peer_id(query) {
            Some(id) => id,
            None => {
                // The peer record may already be gone (removed while
                // blocked). The key-denylist records carry that identity's
                // node id, so unblocking must still clear them by the
                // queried URN/id — otherwise a removed-and-unblocked peer
                // stays denylisted forever.
                let stripped = query
                    .trim()
                    .strip_prefix("urn:kervan:node:")
                    .unwrap_or(query.trim());
                if stripped.len() != 64 {
                    return Ok(None);
                }
                let before = self.blocked_keys.len();
                self.blocked_keys
                    .retain(|rec| rec.reason_node_id.as_deref() != Some(stripped));
                if self.blocked_keys.len() < before {
                    self.save_blocked_keys()?;
                }
                return Ok(None);
            }
        };
        let new_tier = if tier == TrustTier::Untrusted {
            TrustTier::Worker
        } else {
            tier
        };
        if let Some(peer) = self.peers.get_mut(&node_id) {
            peer.trust_tier = new_tier;
            let identity = peer.public_key_base64.clone();
            // Remove records linked to this peer by identity key or by the
            // reason node id (covers noise-only captures from block time).
            self.blocked_keys.retain(|rec| {
                rec.identity_key_base64.as_deref() != Some(identity.as_str())
                    && rec.reason_node_id.as_deref() != Some(node_id.as_str())
            });
            let updated = peer.clone();
            self.save_to_disk()?;
            self.save_blocked_keys()?;
            Ok(Some(updated))
        } else {
            Ok(None)
        }
    }

    /// Returns `true` when either presented key is denylisted (issue #445).
    /// Inputs are authenticated before reaching here: the identity key is
    /// covered by the hello signature and the Noise static key by the XX
    /// handshake, so unauthenticated input cannot poison this match.
    pub fn is_key_blocked(&self, identity_key_base64: &str, noise_static_key_hex: &str) -> bool {
        self.blocked_keys.iter().any(|rec| {
            rec.identity_key_base64.as_deref() == Some(identity_key_base64)
                || rec.noise_static_key_hex.as_deref() == Some(noise_static_key_hex)
        })
    }

    /// Read-only view of the current key denylist (observability/tests).
    pub fn blocked_key_records(&self) -> &[BlockedKeyRecord] {
        &self.blocked_keys
    }

    /// Sets a peer's trust tier (admin, director, worker, observer, untrusted).
    pub fn set_tier(
        &mut self,
        query: &str,
        tier: TrustTier,
    ) -> Result<Option<MeshPeer>, std::io::Error> {
        let node_id = match self.find_peer_id(query) {
            Some(id) => id,
            None => return Ok(None),
        };
        if let Some(peer) = self.peers.get_mut(&node_id) {
            peer.trust_tier = tier;
            let updated = peer.clone();
            self.save_to_disk()?;
            Ok(Some(updated))
        } else {
            Ok(None)
        }
    }

    /// Returns a list of all currently pinned peers.
    pub fn list_peers(&self) -> Vec<MeshPeer> {
        self.peers.values().cloned().collect()
    }

    /// Returns a list of all approved peers (trust tier != Untrusted).
    pub fn list_approved(&self) -> Vec<MeshPeer> {
        self.peers
            .values()
            .filter(|p| p.trust_tier != TrustTier::Untrusted)
            .cloned()
            .collect()
    }

    /// Returns a list of all blocked/untrusted peers.
    pub fn list_blocked(&self) -> Vec<MeshPeer> {
        self.peers
            .values()
            .filter(|p| p.trust_tier == TrustTier::Untrusted)
            .cloned()
            .collect()
    }

    /// Checks if a peer is blocked or untrusted.
    pub fn is_blocked(&self, node_id: &str) -> bool {
        self.peers
            .get(node_id)
            .map(|p| p.trust_tier == TrustTier::Untrusted)
            .unwrap_or(false)
    }

    /// Updates last-seen timestamp and appends new endpoint if provided.
    /// Endpoint growth is capped at [`MAX_PEER_ENDPOINTS`] (issue #446).
    pub fn record_heartbeat(
        &mut self,
        node_id: &str,
        endpoint: Option<&str>,
    ) -> Result<(), std::io::Error> {
        if let Some(peer) = self.peers.get_mut(node_id) {
            peer.last_seen_at = now_secs();
            let mut changed = false;
            if let Some(ep) = endpoint {
                if !peer.endpoints.contains(&ep.to_string()) {
                    if peer.endpoints.len() < MAX_PEER_ENDPOINTS {
                        peer.endpoints.push(ep.to_string());
                        changed = true;
                    } else {
                        // Rotate: drop the oldest recorded endpoint to make room.
                        peer.endpoints.remove(0);
                        peer.endpoints.push(ep.to_string());
                        changed = true;
                    }
                }
            }
            if changed {
                self.save_to_disk()?;
            }
        }
        Ok(())
    }

    /// Returns the filesystem path to this peer registry.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the last observed mtime of the registry file.
    pub fn last_mtime(&self) -> Option<SystemTime> {
        self.last_mtime
    }

    /// Reads and parses the registry file if it changed since `last_mtime`.
    ///
    /// Performs file I/O — call this WITHOUT holding any registry lock.
    pub fn load_if_changed(
        path: &Path,
        last_mtime: Option<SystemTime>,
    ) -> Result<Option<RegistryReload>, std::io::Error> {
        if !path.exists() {
            return Ok(None);
        }
        let metadata = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mtime = metadata.modified().ok();
        if let (Some(last), Some(current)) = (last_mtime, mtime) {
            if last == current {
                return Ok(None);
            }
        }
        let data = match fs::read(path) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let peers = match Self::parse_persisted(&data) {
            Ok(m) => m,
            Err(e) => {
                eprintln!(
                    "[mesh-registry] Warning: failed to parse modified registry on disk: {e}"
                );
                return Ok(None);
            }
        };
        Ok(Some(RegistryReload { mtime, peers }))
    }

    /// Applies externally loaded registry state. Returns `true` if peers changed.
    pub fn apply_reload(&mut self, reload: RegistryReload) -> bool {
        self.last_mtime = reload.mtime;
        if reload.peers != self.peers {
            self.peers = reload.peers;
            true
        } else {
            false
        }
    }

    /// Checks if the on-disk registry file has been modified externally, and reloads
    /// its contents if so. Returns `Ok(true)` if modified and reloaded, `Ok(false)` if unchanged.
    pub fn reload_if_modified(&mut self) -> Result<bool, std::io::Error> {
        match Self::load_if_changed(&self.path, self.last_mtime)? {
            Some(reload) => Ok(self.apply_reload(reload)),
            None => Ok(false),
        }
    }

    /// Atomically persists registry to disk.
    fn save_to_disk(&mut self) -> Result<(), std::io::Error> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(&self.peers).map_err(std::io::Error::other)?;

        let unique_ext = format!("tmp.{}", uuid::Uuid::new_v4());
        let temp_path = self.path.with_extension(unique_ext);
        write_atomic(&temp_path, &json)?;
        fs::rename(&temp_path, &self.path)?;
        self.last_mtime = fs::metadata(&self.path).and_then(|m| m.modified()).ok();
        Ok(())
    }

    /// Atomically persists the key denylist to its sibling file.
    fn save_blocked_keys(&self) -> Result<(), std::io::Error> {
        let target = blocked_keys_path(&self.path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(&self.blocked_keys).map_err(std::io::Error::other)?;
        let unique_ext = format!("tmp.{}", uuid::Uuid::new_v4());
        let temp_path = target.with_extension(unique_ext);
        write_atomic(&temp_path, &json)?;
        fs::rename(&temp_path, &target)?;
        Ok(())
    }
}

/// Writes bytes to `path` with restrictive permissions on Unix. The rename to
/// the final destination is the caller's job (atomic swap pattern).
fn write_atomic(temp_path: &Path, json: &[u8]) -> Result<(), std::io::Error> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true).mode(0o600);
        let mut file = options.open(temp_path)?;
        file.write_all(json)?;
        file.flush()?;
    }
    #[cfg(not(unix))]
    {
        fs::write(temp_path, json)?;
    }
    Ok(())
}

/// Loads the key denylist from disk; a missing file yields an empty list.
fn load_blocked_keys(path: &Path) -> Result<Vec<BlockedKeyRecord>, std::io::Error> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let data = fs::read(path)?;
    serde_json::from_slice(&data)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Registry state freshly loaded from disk, ready to be applied under a lock.
pub struct RegistryReload {
    pub mtime: Option<SystemTime>,
    pub peers: HashMap<String, MeshPeer>,
}

/// Refreshes a shared registry from disk if externally modified. File I/O happens
/// outside the lock (AGENTS.md §3.D); only the in-memory swap takes the write lock.
/// Returns `true` if the peer set changed.
pub async fn refresh_registry(registry: &tokio::sync::RwLock<PeerRegistry>) -> bool {
    let (path, last_mtime) = {
        let reg = registry.read().await;
        (reg.path().to_path_buf(), reg.last_mtime())
    };
    let reload = match PeerRegistry::load_if_changed(&path, last_mtime) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("[mesh-registry] Warning: failed to check registry on disk: {e}");
            None
        }
    };
    match reload {
        Some(reload) => registry.write().await.apply_reload(reload),
        None => false,
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_peer_registry_lifecycle() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");
        let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

        let peer = MeshPeer {
            node_id: "deadbeef".to_string(),
            node_urn: "urn:kervan:node:deadbeef".to_string(),
            alias: "remote-worker".to_string(),
            public_key_base64: "dGVzdC1rZXk=".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["127.0.0.1:4242".to_string()],
            first_seen_at: 0,
            last_seen_at: 0,
            pinned_at: 0,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };

        // First encounter check
        assert_eq!(
            reg.verify_peer_key("deadbeef", "dGVzdC1rZXk="),
            PeerKeyStatus::FirstEncounter
        );

        // Pin peer
        reg.pin_peer(peer.clone()).expect("Pin peer");
        match reg.verify_peer_key("deadbeef", "dGVzdC1rZXk=") {
            PeerKeyStatus::PinnedMatch(pinned) => {
                assert_eq!(pinned.node_id, "deadbeef");
                assert_eq!(pinned.alias, "remote-worker");
                assert!(pinned.pinned_at > 0);
            }
            _ => panic!("Expected PinnedMatch"),
        }

        // Tamper detection
        assert!(matches!(
            reg.verify_peer_key("deadbeef", "dGFtcGVyZWQ="),
            PeerKeyStatus::KeyMismatch { .. }
        ));

        // Persistence verification
        let reloaded = PeerRegistry::load_or_create(&path).expect("Reload");
        assert!(reloaded.get_peer("deadbeef").is_some());
    }

    #[test]
    fn test_peer_registry_blocking_and_filtering() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");
        let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

        let peer1 = MeshPeer {
            node_id: "aabbccdd11223344".to_string(),
            node_urn: "urn:kervan:node:aabbccdd11223344".to_string(),
            alias: "worker-1".to_string(),
            public_key_base64: "a2V5LTE=".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["10.0.0.1:4242".to_string()],
            first_seen_at: 100,
            last_seen_at: 100,
            pinned_at: 100,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };

        let peer2 = MeshPeer {
            node_id: "eeff001122334455".to_string(),
            node_urn: "urn:kervan:node:eeff001122334455".to_string(),
            alias: "director-2".to_string(),
            public_key_base64: "a2V5LTI=".to_string(),
            trust_tier: TrustTier::Director,
            endpoints: vec!["10.0.0.2:4242".to_string()],
            first_seen_at: 100,
            last_seen_at: 100,
            pinned_at: 100,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };

        reg.pin_peer(peer1).expect("Pin peer1");
        reg.pin_peer(peer2).expect("Pin peer2");

        assert_eq!(reg.list_approved().len(), 2);
        assert_eq!(reg.list_blocked().len(), 0);

        // Find by alias
        let found = reg.find_peer("worker-1").expect("Find by alias");
        assert_eq!(found.node_id, "aabbccdd11223344");

        // Find by URN
        let found_urn = reg
            .find_peer("urn:kervan:node:eeff001122334455")
            .expect("Find by URN");
        assert_eq!(found_urn.alias, "director-2");

        // Block peer1 by alias
        let blocked = reg
            .block_peer("worker-1", None)
            .expect("Block peer")
            .expect("Found");
        assert_eq!(blocked.trust_tier, TrustTier::Untrusted);
        assert!(reg.is_blocked("aabbccdd11223344"));

        assert_eq!(reg.list_approved().len(), 1);
        assert_eq!(reg.list_blocked().len(), 1);
        assert_eq!(reg.list_blocked()[0].alias, "worker-1");

        // Unblock peer1 back to Admin
        let unblocked = reg
            .unblock_peer("aabbccdd11223344", TrustTier::Admin)
            .expect("Unblock")
            .expect("Found");
        assert_eq!(unblocked.trust_tier, TrustTier::Admin);
        assert!(!reg.is_blocked("aabbccdd11223344"));
        assert_eq!(reg.list_approved().len(), 2);
        assert_eq!(reg.list_blocked().len(), 0);

        // Set tier
        let tiered = reg
            .set_tier("director-2", TrustTier::Observer)
            .expect("Set tier")
            .expect("Found");
        assert_eq!(tiered.trust_tier, TrustTier::Observer);
    }

    #[test]
    fn test_peer_registry_reload_if_modified() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");

        let mut daemon_reg = PeerRegistry::load_or_create(&path).expect("Create daemon reg");
        let mut cli_reg = PeerRegistry::load_or_create(&path).expect("Load cli reg");

        // Initially no change
        assert!(!daemon_reg.reload_if_modified().expect("reload check"));

        // CLI pins a new peer and saves to disk
        let peer = MeshPeer {
            node_id: "node_alpha_1234".to_string(),
            node_urn: "urn:kervan:node:node_alpha_1234".to_string(),
            alias: "alpha-worker".to_string(),
            public_key_base64: "a2V5LWFscGhh".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["192.168.1.100:4242".to_string()],
            first_seen_at: 100,
            last_seen_at: 100,
            pinned_at: 100,
            allowed_projects: vec!["*".to_string()],
            last_seen_seq: 0,
        };
        cli_reg.pin_peer(peer).expect("CLI pin peer");

        // Daemon reloads and observes the change
        assert!(daemon_reg.reload_if_modified().expect("reload check"));
        assert!(daemon_reg.get_peer("node_alpha_1234").is_some());
        assert_eq!(
            daemon_reg.get_peer("node_alpha_1234").unwrap().alias,
            "alpha-worker"
        );

        // Subsequent check returns false (no new modifications)
        assert!(!daemon_reg.reload_if_modified().expect("subsequent check"));

        // CLI updates tier to Admin
        cli_reg
            .set_tier("alpha-worker", TrustTier::Admin)
            .expect("CLI set tier");
        assert!(daemon_reg.reload_if_modified().expect("reload check"));
        assert_eq!(
            daemon_reg.get_peer("node_alpha_1234").unwrap().trust_tier,
            TrustTier::Admin
        );
    }

    /// Issue #445: blocking records the peer's keys; a fresh node URN
    /// presenting the same identity key (or Noise static key) is denied
    /// before the first-encounter branch. Unblocking clears the records so
    /// re-pairing is possible.
    #[test]
    fn test_key_denylist_blocks_reentry_under_new_urn() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");
        let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

        let peer = MeshPeer {
            node_id: "aa11".to_string(),
            node_urn: "urn:kervan:node:aa11".to_string(),
            alias: "revoked-worker".to_string(),
            public_key_base64: "aWRlbnRpdHkta2V5".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 10,
            last_seen_at: 10,
            pinned_at: 10,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };
        reg.pin_peer(peer).expect("Pin peer");

        reg.block_peer("aa11", Some("aa".repeat(32)).as_deref())
            .expect("Block")
            .expect("Found");

        // Same identity key under a brand-new node id: denied.
        assert!(reg.is_key_blocked("aWRlbnRpdHkta2V5", &"bb".repeat(32)));
        // Noise static key alone: denied.
        assert!(reg.is_key_blocked("c2VuYXRpb24ta2V5", &"aa".repeat(32)));
        // Unknown pair: not denied.
        assert!(!reg.is_key_blocked("unknown-key", &"cc".repeat(32)));

        // Records persist across a reload.
        let mut reloaded = PeerRegistry::load_or_create(&path).expect("Reload");
        assert_eq!(reloaded.blocked_key_records().len(), 1);
        assert!(reloaded.is_key_blocked("aWRlbnRpdHkta2V5", &"bb".repeat(32)));

        // Unblock clears the denylist entries for this peer.
        reloaded
            .unblock_peer("aa11", TrustTier::Worker)
            .expect("Unblock")
            .expect("Found");
        assert!(!reloaded.is_key_blocked("aWRlbnRpdHkta2V5", &"aa".repeat(32)));
        assert!(reloaded.blocked_key_records().is_empty());
        let after_unblock = PeerRegistry::load_or_create(&path).expect("Reload");
        assert!(after_unblock.blocked_key_records().is_empty());
    }

    /// Issue #446: stored endpoints per peer are capped; the oldest endpoint
    /// rotates out instead of growing the record without bound.
    #[test]
    fn test_record_heartbeat_caps_stored_endpoints() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");
        let mut reg = PeerRegistry::load_or_create(&path).expect("Create registry");

        let peer = MeshPeer {
            node_id: "cap-peer".to_string(),
            node_urn: "urn:kervan:node:cap-peer".to_string(),
            alias: "capped".to_string(),
            public_key_base64: "Y2FwLWtleQ==".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec!["10.0.0.1:1".to_string()],
            first_seen_at: 10,
            last_seen_at: 10,
            pinned_at: 10,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };
        reg.pin_peer(peer).expect("Pin peer");

        for i in 2..=MAX_PEER_ENDPOINTS + 4 {
            reg.record_heartbeat("cap-peer", Some(&format!("10.0.0.{i}:1")))
                .expect("Heartbeat");
        }

        let stored = reg.get_peer("cap-peer").expect("Peer").endpoints.clone();
        assert_eq!(stored.len(), MAX_PEER_ENDPOINTS);
        // The first seen endpoint rotated out; the newest is present.
        assert!(!stored.contains(&"10.0.0.1:1".to_string()));
        assert!(stored.contains(&format!("10.0.0.{}:1", MAX_PEER_ENDPOINTS + 4)));
    }

    #[test]
    fn test_concurrent_registry_mutations() {
        let dir = TempDir::new().expect("TempDir");
        let path = dir.path().join("mesh_peers.json");

        let mut reg1 = PeerRegistry::load_or_create(&path).expect("Create reg1");
        let mut reg2 = PeerRegistry::load_or_create(&path).expect("Create reg2");

        let p1 = MeshPeer {
            node_id: "node_1".to_string(),
            node_urn: "urn:kervan:node:node_1".to_string(),
            alias: "worker-1".to_string(),
            public_key_base64: "cGsx".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 10,
            last_seen_at: 10,
            pinned_at: 10,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };
        let p2 = MeshPeer {
            node_id: "node_2".to_string(),
            node_urn: "urn:kervan:node:node_2".to_string(),
            alias: "worker-2".to_string(),
            public_key_base64: "cGsy".to_string(),
            trust_tier: TrustTier::Worker,
            endpoints: vec![],
            first_seen_at: 10,
            last_seen_at: 10,
            pinned_at: 10,
            allowed_projects: vec![],
            last_seen_seq: 0,
        };

        // Reg1 pins p1
        reg1.pin_peer(p1).expect("Pin p1");

        // Reg2 reloads, then pins p2
        assert!(reg2.reload_if_modified().expect("Reg2 reload"));
        assert!(reg2.get_peer("node_1").is_some());
        reg2.pin_peer(p2).expect("Pin p2");

        // Reg1 reloads and now has both p1 and p2
        assert!(reg1.reload_if_modified().expect("Reg1 reload"));
        assert!(reg1.get_peer("node_1").is_some());
        assert!(reg1.get_peer("node_2").is_some());
    }
}
