// Signed Discovery Beacons and UDP Multicast Fallback (Plan 23B)
//
// Invariant: Announcements contain verifiable public identity, port, and capability tags
// signed with the node's Ed25519 private key. Private keys are NEVER broadcast.
// Replay protection: rolling 60-second timestamp freshness window.

use super::identity::NodeIdentity;
use crate::utils::time::now_secs;
use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::UdpSocket;
use tokio::sync::Notify;

/// Rolling freshness ceiling for discovery beacons (60 seconds).
pub const BEACON_MAX_SKEW_SECS: u64 = 60;

/// Cap on the advertised capability list, in JOINED (comma-separated) TXT
/// characters (adversarial review of #645): mdns-sd silently truncates each
/// TXT property to 255 bytes, and a truncated `caps` value would fail the
/// caps-bound signature verification on the receiver — making an
/// over-decorated node undiscoverable over mDNS entirely. Tags are dropped
/// from the end until the joined list fits, with a loud warning.
pub const MAX_BEACON_CAPS_JOINED_CHARS: usize = 200;

/// Default IPv4 multicast group and port for beacon fallback.
pub const DEFAULT_MULTICAST_ADDR: &str = "239.255.42.99:53535";

/// Verifiable discovery announcement broadcast over mDNS TXT or UDP multicast.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoveryBeaconPayload {
    pub v: u8,
    pub node_id: String,
    pub node_urn: String,
    pub alias: String,
    pub port: u16,
    pub caps: Vec<String>,
    pub ts: u64,
    pub sig: String,
}

impl DiscoveryBeaconPayload {
    /// Creates and cryptographically signs a discovery beacon.
    pub fn create(
        identity: &NodeIdentity,
        port: u16,
        capabilities: &[String],
    ) -> Result<Self, io::Error> {
        let ts = now_secs();
        // Wire format v3 (#645): the alias AND the advertised capability
        // list are covered by the signature. Alias squatting (v2) and
        // capability forging — rewriting the TXT `caps` of a legitimately
        // signed beacon to steer or starve dispatch — are both
        // cryptographically rejected. Peers are the same binary family;
        // beacons whose signature was produced over an older canonical
        // format fail verification.
        // Bound the advertised caps so the joined TXT value cannot hit
        // mdns-sd's silent 255-byte truncation (see MAX_BEACON_CAPS_JOINED_CHARS).
        let mut caps: Vec<String> = Vec::with_capacity(capabilities.len());
        for c in capabilities {
            if !caps.contains(c) {
                caps.push(c.clone());
            }
        }
        let joined_len = |c: &[String]| {
            c.iter()
                .map(|s| s.len() + 1)
                .sum::<usize>()
                .saturating_sub(1)
        };
        while !caps.is_empty() && joined_len(&caps) > MAX_BEACON_CAPS_JOINED_CHARS {
            let dropped = caps.pop().expect("!caps.is_empty()");
            crate::log_lifecycle!(
                warn,
                "[mesh-beacon] dropping capability '{dropped}' from discovery advertisement: joined caps exceed {} chars",
                MAX_BEACON_CAPS_JOINED_CHARS
            );
        }

        let canonical = canonical_beacon_msg(&identity.node_id, &identity.alias, port, ts, &caps);
        let sig_bytes = identity.sign(canonical.as_bytes())?;

        Ok(Self {
            v: 1,
            node_id: identity.node_id.clone(),
            node_urn: identity.node_urn.clone(),
            alias: identity.alias.clone(),
            port,
            caps,
            ts,
            sig: BASE64.encode(sig_bytes),
        })
    }

    /// Verifies the cryptographic signature and freshness of a discovery beacon.
    pub fn verify(&self, max_skew_secs: Option<u64>) -> Result<VerifyingKey, io::Error> {
        // 1. Freshness check
        let skew_limit = max_skew_secs.unwrap_or(BEACON_MAX_SKEW_SECS);
        let now = now_secs();
        let delta = now.abs_diff(self.ts);
        if delta > skew_limit {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Beacon timestamp expired (delta: {delta}s, max: {skew_limit}s)"),
            ));
        }

        // 2. Parse 32-byte Ed25519 public key
        let pub_bytes = hex_decode(&self.node_id).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid node_id hex: {e}"),
            )
        })?;
        if pub_bytes.len() != 32 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "node_id must be exactly 32 bytes (64 hex characters)",
            ));
        }

        let mut key_arr = [0u8; 32];
        key_arr.copy_from_slice(&pub_bytes);
        let vk = VerifyingKey::from_bytes(&key_arr).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Invalid Ed25519 verifying key: {e}"),
            )
        })?;

        // 3. Verify signature
        let sig_bytes = BASE64.decode(&self.sig).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Malformed base64 signature: {e}"),
            )
        })?;
        if sig_bytes.len() != 64 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Signature must be exactly 64 bytes",
            ));
        }

        let mut sig_arr = [0u8; 64];
        sig_arr.copy_from_slice(&sig_bytes);
        let signature = Signature::from_bytes(&sig_arr);

        let canonical =
            canonical_beacon_msg(&self.node_id, &self.alias, self.port, self.ts, &self.caps);
        vk.verify(canonical.as_bytes(), &signature).map_err(|_| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Cryptographic beacon signature verification failed",
            )
        })?;

        Ok(vk)
    }
}

/// Canonical signed message of a discovery beacon (#645 wire format):
/// the advertised alias and the capability list (sorted, deduplicated) are
/// bound into the signature alongside the node id, port, and timestamp, so
/// an attacker cannot re-announce a legitimately signed id under a squatted
/// alias or with a forged capability list.
pub fn canonical_beacon_msg(
    node_id: &str,
    alias: &str,
    port: u16,
    ts: u64,
    caps: &[String],
) -> String {
    let mut caps_sorted: Vec<&str> = caps.iter().map(|s| s.as_str()).collect();
    caps_sorted.sort_unstable();
    caps_sorted.dedup();
    format!(
        "kervan:mesh:beacon:v3:{}:{}:{}:{}:{}",
        node_id,
        alias,
        port,
        ts,
        caps_sorted.join(",")
    )
}

fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("Odd length hex string".to_string());
    }
    let mut bytes = Vec::with_capacity(s.len() / 2);
    for i in (0..s.len()).step_by(2) {
        let byte =
            u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("Invalid hex byte: {e}"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

/// UDP multicast beacon listener and broadcaster for LAN discovery fallback.
pub struct MulticastBeaconChannel {
    socket: Arc<UdpSocket>,
    multicast_addr: SocketAddr,
    shutdown_notify: Arc<Notify>,
}

impl MulticastBeaconChannel {
    /// Binds and joins a UDP multicast group on the specified address.
    pub async fn bind(multicast_addr_str: &str) -> Result<Self, io::Error> {
        let target_addr: SocketAddr = multicast_addr_str
            .parse()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

        let port = target_addr.port();
        let bind_addr = SocketAddr::from(([0, 0, 0, 0], port));

        // Use socket2 to configure reuse_port / reuse_address before Tokio binding
        let socket2_sock = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        )?;
        socket2_sock.set_reuse_address(true)?;
        #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
        {
            let _ = socket2_sock.set_reuse_port(true);
        }
        let _ = socket2_sock.set_multicast_loop_v4(true);
        socket2_sock.set_nonblocking(true)?;
        socket2_sock.bind(&bind_addr.into())?;

        let std_socket: std::net::UdpSocket = socket2_sock.into();
        let socket = UdpSocket::from_std(std_socket)?;

        if let SocketAddr::V4(v4_target) = target_addr {
            let multi_ip = *v4_target.ip();
            let _ = socket.join_multicast_v4(multi_ip, std::net::Ipv4Addr::UNSPECIFIED);
        }

        Ok(Self {
            socket: Arc::new(socket),
            multicast_addr: target_addr,
            shutdown_notify: Arc::new(Notify::new()),
        })
    }

    /// Broadcasts a signed beacon packet over the multicast socket.
    pub async fn send_beacon(&self, payload: &DiscoveryBeaconPayload) -> Result<(), io::Error> {
        let json_bytes = serde_json::to_vec(payload).map_err(io::Error::other)?;
        self.socket
            .send_to(&json_bytes, self.multicast_addr)
            .await?;
        Ok(())
    }

    /// Receives a beacon packet from the multicast socket.
    pub async fn recv_beacon(&self) -> Result<(DiscoveryBeaconPayload, SocketAddr), io::Error> {
        let mut buf = [0u8; 4096];
        let (len, remote_addr) = self.socket.recv_from(&mut buf).await?;
        let payload: DiscoveryBeaconPayload =
            serde_json::from_slice(&buf[..len]).map_err(io::Error::other)?;
        Ok((payload, remote_addr))
    }

    /// Shuts down the channel.
    pub fn shutdown(&self) {
        self.shutdown_notify.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::super::identity::hex_encode;
    use super::*;

    #[test]
    fn test_beacon_signing_and_verification_roundtrip() {
        let id = NodeIdentity::generate(Some("gpu-node-01".to_string()));
        let caps = vec!["linux-x86_64".to_string(), "cuda-12".to_string()];

        let beacon =
            DiscoveryBeaconPayload::create(&id, 4242, &caps).expect("Create beacon payload");
        assert_eq!(beacon.alias, "gpu-node-01");
        assert_eq!(beacon.port, 4242);
        assert_eq!(beacon.caps, caps);

        // Verification succeeds with fresh timestamp
        let vk = beacon.verify(Some(60)).expect("Verify beacon");
        assert_eq!(hex_encode(&vk.to_bytes()), id.node_id);

        // Tampering with port causes verification failure
        let mut tampered = beacon.clone();
        tampered.port = 1337;
        assert!(tampered.verify(Some(60)).is_err());

        // Expired timestamp causes verification failure
        let mut expired = beacon;
        expired.ts -= 120;
        assert!(expired.verify(Some(60)).is_err());
    }

    /// Issue #446: the alias is covered by the beacon signature. A tampered
    /// alias fails verification, and a beacon signed with the alias-unbound
    /// legacy message (v1 wire format) is rejected — both sides must be the
    /// same binary family for discovery to work.
    #[test]
    fn test_beacon_alias_is_signature_bound() {
        let id = NodeIdentity::generate(Some("honest-alias".to_string()));
        let beacon = DiscoveryBeaconPayload::create(&id, 4242, &[]).expect("Create beacon");

        // Alias tampering (squatting) fails verification.
        let mut squatted = beacon.clone();
        squatted.alias = "victim-alias".to_string();
        assert!(squatted.verify(Some(60)).is_err());

        // Legacy alias-unbound signature (old wire format) is rejected.
        let legacy_canonical = format!(
            "kervan:mesh:beacon:v1:{}:{}:{}",
            id.node_id, beacon.port, beacon.ts
        );
        let legacy_sig = id.sign(legacy_canonical.as_bytes()).expect("Sign legacy");
        let mut legacy = beacon.clone();
        legacy.sig = BASE64.encode(legacy_sig);
        assert!(
            legacy.verify(Some(60)).is_err(),
            "alias-unbound legacy signature must fail verification"
        );

        // The properly alias-bound beacon still verifies.
        assert!(beacon.verify(Some(60)).is_ok());
    }

    /// Regression (#645, adversarial review): an over-long capability list
    /// is trimmed at creation so the joined TXT value can never hit
    /// mdns-sd's silent 255-byte truncation — a truncated list would fail
    /// the caps-bound signature on the receiver and make the node
    /// undiscoverable over mDNS entirely.
    #[test]
    fn oversized_capability_lists_are_trimmed_to_fit_txt() {
        let id = NodeIdentity::generate(Some("caps-flood".to_string()));
        let caps: Vec<String> = (0..40)
            .map(|i| format!("capability-tag-{i:02}-padding-padding"))
            .collect();
        let beacon = DiscoveryBeaconPayload::create(&id, 4242, &caps).expect("Create beacon");
        let joined = beacon.caps.join(",");
        assert!(
            joined.len() <= MAX_BEACON_CAPS_JOINED_CHARS,
            "joined caps must fit the TXT budget: {} chars",
            joined.len()
        );
        assert!(beacon.caps.len() < caps.len(), "overflow tags dropped");
        assert!(
            beacon.verify(Some(60)).is_ok(),
            "the trimmed list is what is signed and verified"
        );
    }

    /// Regression (#645): the advertised capability list is covered by the
    /// signature. A forged `caps` rewrite — steering dispatch toward or
    /// away from a healthy node — fails verification, and equivalent cap
    /// lists sign identically regardless of order or duplicates.
    #[test]
    fn test_beacon_caps_are_signature_bound() {
        let id = NodeIdentity::generate(Some("cap-node".to_string()));
        let beacon = DiscoveryBeaconPayload::create(&id, 4242, &["rustc".to_string()])
            .expect("Create beacon");

        // Mutating caps on a valid beacon fails verification.
        let mut forged = beacon.clone();
        forged.caps = vec!["rustc".to_string(), "cuda-12".to_string()];
        assert!(
            forged.verify(Some(60)).is_err(),
            "rewriting the advertised caps must fail verification"
        );
        let mut stripped = beacon.clone();
        stripped.caps = Vec::new();
        assert!(stripped.verify(Some(60)).is_err());

        // Order and duplicates are canonical: equivalent lists sign alike.
        let reordered = DiscoveryBeaconPayload::create(
            &id,
            4242,
            &[
                "cuda-12".to_string(),
                "rustc".to_string(),
                "cuda-12".to_string(),
            ],
        )
        .expect("Create reordered beacon");
        let reordered_canonical = canonical_beacon_msg(
            &id.node_id,
            &id.alias,
            4242,
            reordered.ts,
            &["rustc".to_string(), "cuda-12".to_string()],
        );
        assert_eq!(
            canonical_beacon_msg(&id.node_id, &id.alias, 4242, reordered.ts, &reordered.caps),
            reordered_canonical,
            "cap order and duplicates must not change the signed message"
        );
    }
}
