// Pairing State Machine, Capability Detection and Discovered Peer Cache (Plan 23B)
//
// Invariant: Discovered peers on LAN are tracked with capability tags and endpoints.
// Un-pinned peers remain in Discovered / Quarantined state until operator Consent Gate approval.
// Pinned peers auto-connect zero-touch in the background.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;

/// Reachability status of a discovered peer's advertised endpoints.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReachabilityStatus {
    VerifiedReachable,
    Unreachable,
    Unchecked,
}

impl std::fmt::Display for ReachabilityStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::VerifiedReachable => write!(f, "verified_reachable"),
            Self::Unreachable => write!(f, "unreachable"),
            Self::Unchecked => write!(f, "unchecked"),
        }
    }
}

fn default_reachability() -> ReachabilityStatus {
    ReachabilityStatus::Unchecked
}

/// A remote BaoClaw node discovered on the local network (LAN / Wi-Fi / subnet).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveredPeer {
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub endpoints: Vec<String>,
    pub capabilities: Vec<String>,
    pub last_seen_at: u64,
    pub is_pinned: bool,
    pub is_blocked: bool,
    #[serde(default = "default_reachability")]
    pub reachability: ReachabilityStatus,
    #[serde(default)]
    pub last_verified_at: Option<u64>,
    #[serde(default)]
    pub reachable_endpoint: Option<String>,
}

/// Consent Gate request payload raised when a never-before-seen peer is discovered.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FirstEncounterConsentRequest {
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub endpoint: String,
    pub capabilities: Vec<String>,
    pub sas_pin: String,
    pub created_at: u64,
}

/// Detects local host platform and toolchain capabilities for discovery announcements.
pub fn detect_system_capabilities(extra_caps: &[String]) -> Vec<String> {
    let mut caps = Vec::new();

    // 1. OS and CPU architecture (e.g. "linux-x86_64", "macos-aarch64")
    caps.push(format!(
        "{}-{}",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));

    // 2. Rust toolchain detection
    if std::path::Path::new("/usr/bin/cargo").exists()
        || std::env::var("HOME")
            .map(|h| std::path::Path::new(&h).join(".cargo/bin/cargo").exists())
            .unwrap_or(false)
    {
        caps.push("rust".to_string());
    }

    // 3. Container runtime detection
    if std::path::Path::new("/usr/bin/docker").exists()
        || std::path::Path::new("/var/run/docker.sock").exists()
    {
        caps.push("docker".to_string());
    }

    // 4. Hardware accelerator / GPU detection
    if std::path::Path::new("/dev/nvidia0").exists()
        || std::path::Path::new("/usr/local/cuda").exists()
        || std::env::var("CUDA_PATH").is_ok()
    {
        caps.push("cuda".to_string());
    }

    // 5. User-configured extra capabilities
    for c in extra_caps {
        let trimmed = c.trim().to_string();
        if !trimmed.is_empty() && !caps.contains(&trimmed) {
            caps.push(trimmed);
        }
    }

    caps
}

/// In-memory cache of peers discovered via mDNS or UDP multicast.
#[derive(Clone, Default)]
pub struct PairingState {
    discovered: Arc<RwLock<HashMap<String, DiscoveredPeer>>>,
}

impl PairingState {
    pub fn new() -> Self {
        Self {
            discovered: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    /// Records or updates a discovered peer in the cache.
    pub async fn record_peer(&self, peer: DiscoveredPeer) {
        let mut map = self.discovered.write().await;
        if let Some(existing) = map.get_mut(&peer.node_id) {
            existing.last_seen_at = peer.last_seen_at;
            existing.alias = peer.alias;
            existing.capabilities = peer.capabilities;
            existing.is_pinned = peer.is_pinned;
            existing.is_blocked = peer.is_blocked;
            for ep in peer.endpoints.into_iter().rev() {
                if let Some(pos) = existing.endpoints.iter().position(|e| e == &ep) {
                    existing.endpoints.remove(pos);
                }
                existing.endpoints.insert(0, ep);
            }
            if peer.reachability != ReachabilityStatus::Unchecked {
                existing.reachability = peer.reachability;
                existing.last_verified_at = peer.last_verified_at;
                existing.reachable_endpoint = peer.reachable_endpoint;
            }
        } else {
            map.insert(peer.node_id.clone(), peer);
        }
    }

    /// Updates the verified reachability status and timestamp of a discovered peer.
    pub async fn update_reachability(
        &self,
        node_id: &str,
        status: ReachabilityStatus,
        reachable_endpoint: Option<String>,
        verified_at: u64,
    ) {
        let mut map = self.discovered.write().await;
        if let Some(peer) = map.get_mut(node_id) {
            peer.reachability = status;
            peer.reachable_endpoint = reachable_endpoint;
            peer.last_verified_at = Some(verified_at);
        }
    }

    /// Returns a list of all currently discovered peers.
    pub async fn list_discovered(&self) -> Vec<DiscoveredPeer> {
        let map = self.discovered.read().await;
        map.values().cloned().collect()
    }

    /// Resolves a discovered peer by alias, URN, full hex ID, or partial prefix.
    pub async fn find_discovered(&self, query: &str) -> Option<DiscoveredPeer> {
        let q = query.trim();
        let stripped = q.strip_prefix("urn:baoclaw:node:").unwrap_or(q);
        let map = self.discovered.read().await;

        if let Some(p) = map.get(stripped) {
            return Some(p.clone());
        }
        for p in map.values() {
            if p.alias.eq_ignore_ascii_case(q) || p.node_urn == q {
                return Some(p.clone());
            }
            if stripped.len() >= 8 && p.node_id.starts_with(stripped) {
                return Some(p.clone());
            }
        }
        None
    }

    /// Prunes entries not seen within `ttl_secs`.
    pub async fn prune_stale(&self, ttl_secs: u64) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let mut map = self.discovered.write().await;
        map.retain(|_, p| now.saturating_sub(p.last_seen_at) <= ttl_secs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_pairing_state_lifecycle() {
        let state = PairingState::new();

        let peer = DiscoveredPeer {
            node_id: "abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890".to_string(),
            node_urn:
                "urn:baoclaw:node:abcdef1234567890abcdef1234567890abcdef1234567890abcdef1234567890"
                    .to_string(),
            alias: "worker-box".to_string(),
            endpoints: vec!["192.168.1.100:4242".to_string()],
            capabilities: vec!["linux-x86_64".to_string()],
            last_seen_at: 1000,
            is_pinned: false,
            is_blocked: false,
            reachability: ReachabilityStatus::Unchecked,
            last_verified_at: None,
            reachable_endpoint: None,
        };

        state.record_peer(peer.clone()).await;

        let found_by_alias = state.find_discovered("worker-box").await;
        assert!(found_by_alias.is_some());
        assert_eq!(found_by_alias.unwrap().node_id, peer.node_id);

        let found_by_prefix = state.find_discovered("abcdef12").await;
        assert!(found_by_prefix.is_some());

        let list = state.list_discovered().await;
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn test_system_capabilities_detection() {
        let extra = vec!["custom-worker-cap".to_string()];
        let caps = detect_system_capabilities(&extra);
        assert!(caps.contains(&"custom-worker-cap".to_string()));
        assert!(caps
            .iter()
            .any(|c| c.contains("linux") || c.contains("windows") || c.contains("macos")));
    }
}
