// Zero-Configuration LAN Peer Discovery Engine (Plan 23B)
//
// Invariant: Native DNS-SD service registration and continuous browsing via mdns-sd
// with signed UDP multicast fallback. Zero external daemon dependencies.
// Verifies Ed25519 beacon signatures, auto-connects to pinned peers, and quarantines
// first-encounter peers at the Consent Gate.

use super::beacon::{DiscoveryBeaconPayload, MulticastBeaconChannel};
use super::beacon_diagnostics::{public_fingerprint, sanitize_alias, BeaconRejectionSummary};
use super::beacon_txt::{beacon_to_txt_properties, parse_beacon_txt_fields, RawBeaconTxt};
use super::identity::{NodeIdentity, NODE_URN_PREFIX};
use super::noise::HandshakeOutcome;
use super::pairing::{
    detect_system_capabilities, DiscoveredPeer, PairingState, ReachabilityStatus,
};
use super::peers::PeerRegistry;
use super::transport::{MeshClient, MeshTransportServer};
use crate::config::MeshConfig;
use crate::utils::time::now_secs;
use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Notify, RwLock};

/// RFC 6763 DNS-SD service type for Kervan mesh daemons, single-sourced in `crate::brand`.
pub use crate::brand::MDNS_SERVICE_TYPE as MESH_SERVICE_TYPE;

/// How often the discovered-peer cache sweep runs (issue #446).
pub const DISCOVERY_PRUNE_INTERVAL_SECS: u64 = 60;
/// Entries not refreshed by a beacon within this window are pruned from the
/// discovered-peer cache (issue #446), so attackers minting fresh keypairs
/// per beacon cannot grow local state without bound.
pub const DISCOVERED_PEER_TTL_SECS: u64 = 900;

/// Resolves the port a discovery beacon should advertise: the transport
/// server's actually bound port when a listener is up (a `listen_port: 0`
/// config gets an OS-assigned ephemeral port that peers must learn), else the
/// configured `listen_port` (passive/disabled modes where no transport server was created).
///
/// The result is computed once at manager construction — the transport server
/// never rebinds at runtime today. If a runtime rebind path is ever added,
/// the beacon registration and its 30s refresh task below must be re-armed
/// with the new port in the same change.
pub fn beacon_port(config_port: u16, actual_bound: Option<u16>) -> u16 {
    actual_bound.unwrap_or(config_port)
}

/// Manages LAN service registration, browsing, and discovery events.
pub struct MeshDiscoveryManager {
    identity: NodeIdentity,
    config: MeshConfig,
    registry: Arc<RwLock<PeerRegistry>>,
    pairing_state: Arc<PairingState>,
    transport_server: Option<Arc<MeshTransportServer>>,
    mdns_daemon: Option<ServiceDaemon>,
    shutdown_notify: Arc<Notify>,
}

impl MeshDiscoveryManager {
    /// Starts the LAN discovery manager (mDNS daemon + UDP multicast fallback).
    pub async fn start(
        identity: NodeIdentity,
        config: MeshConfig,
        registry: Arc<RwLock<PeerRegistry>>,
        transport_server: Option<Arc<MeshTransportServer>>,
    ) -> Result<Arc<Self>, io::Error> {
        let pairing_state = Arc::new(PairingState::new());
        let shutdown_notify = Arc::new(Notify::new());

        if !config.discovery_enabled || config.discovery_mode == "disabled" {
            return Ok(Arc::new(Self {
                identity,
                config,
                registry,
                pairing_state,
                transport_server,
                mdns_daemon: None,
                shutdown_notify,
            }));
        }

        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        let local_caps = detect_system_capabilities(&config.capabilities);

        // 24E E2: advertise the transport server's actual bound port — config
        // `listen_port: 0` means "pick an ephemeral port", and beacons must
        // announce the real one or peers dial a dead endpoint.
        let actual_port = transport_server.as_ref().map(|s| s.local_addr.port());
        let effective_port = beacon_port(config.listen_port, actual_port);
        if effective_port != config.listen_port {
            crate::log_lifecycle!(
                info,
                "[mesh] beacon announcing actual bound port {} (config said {})",
                effective_port,
                config.listen_port
            );
        }

        // 1. Service Registration (unless passive mode)
        if config.discovery_mode != "passive" {
            let beacon = DiscoveryBeaconPayload::create(&identity, effective_port, &local_caps)?;
            let instance_name = format!("{}_{}", identity.alias, &identity.node_id[..8]);
            let host_name = format!("{}.local.", identity.alias);
            let properties = beacon_to_txt_properties(beacon);

            let service_info = ServiceInfo::new(
                MESH_SERVICE_TYPE,
                &instance_name,
                &host_name,
                "",
                effective_port,
                properties,
            )
            .map_err(io::Error::other)?
            .enable_addr_auto();

            daemon.register(service_info).map_err(io::Error::other)?;
            crate::log_lifecycle!(
                info,
                "[mesh-discovery] Registered mDNS service '{}' on port {}",
                instance_name,
                effective_port
            );

            // Periodic mDNS announcement refresh task (every 30 seconds)
            let r_daemon = daemon.clone();
            let r_identity = identity.clone();
            let r_port = effective_port;
            let r_caps = local_caps.clone();
            let r_notify = shutdown_notify.clone();

            tokio::spawn(async move {
                let mut interval = tokio::time::interval(Duration::from_secs(30));
                interval.tick().await;
                loop {
                    tokio::select! {
                        _ = r_notify.notified() => break,
                        _ = interval.tick() => {
                            if let Ok(fresh_beacon) =
                                DiscoveryBeaconPayload::create(&r_identity, r_port, &r_caps)
                            {
                                let inst =
                                    format!("{}_{}", r_identity.alias, &r_identity.node_id[..8]);
                                let host = format!("{}.local.", r_identity.alias);
                                let props = beacon_to_txt_properties(fresh_beacon);

                                if let Ok(s_info) = ServiceInfo::new(
                                    MESH_SERVICE_TYPE,
                                    &inst,
                                    &host,
                                    "",
                                    r_port,
                                    props,
                                ) {
                                    let _ = r_daemon.register(s_info.enable_addr_auto());
                                }
                            }
                        }
                    }
                }
            });
        }

        // 2. Service Browser Task
        let receiver = daemon.browse(MESH_SERVICE_TYPE).map_err(io::Error::other)?;
        let mgr = Arc::new(Self {
            identity: identity.clone(),
            config: config.clone(),
            registry: registry.clone(),
            pairing_state: pairing_state.clone(),
            transport_server: transport_server.clone(),
            mdns_daemon: Some(daemon),
            shutdown_notify: shutdown_notify.clone(),
        });

        let b_mgr = mgr.clone();
        tokio::spawn(async move {
            let s_notify = b_mgr.shutdown_notify.clone();
            loop {
                tokio::select! {
                    _ = s_notify.notified() => break,
                    event_res = receiver.recv_async() => {
                        match event_res {
                            Ok(ServiceEvent::ServiceResolved(info)) => {
                                b_mgr.handle_resolved_service(&info).await;
                            }
                            Ok(_) => {}
                            Err(_) => break,
                        }
                    }
                }
            }
        });

        // 3. UDP Multicast Fallback (if enabled)
        if config.multicast_enabled {
            let m_addr = config.multicast_addr.clone();
            let m_mgr = mgr.clone();
            tokio::spawn(async move {
                m_mgr.run_multicast_loop(&m_addr).await;
            });
        }

        // 4. Discovered-peer cache sweep (issue #446): prune_stale on a timer
        // so the cache is bounded even under beacon floods with fresh
        // keypairs. Lives on the manager's shutdown notify.
        let p_pairing = pairing_state.clone();
        let p_notify = shutdown_notify.clone();
        tokio::spawn(async move {
            let mut interval =
                tokio::time::interval(Duration::from_secs(DISCOVERY_PRUNE_INTERVAL_SECS.max(1)));
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = p_notify.notified() => break,
                    _ = interval.tick() => {
                        p_pairing.prune_stale(DISCOVERED_PEER_TTL_SECS).await;
                    }
                }
            }
        });

        Ok(mgr)
    }

    /// Processes an mDNS resolved service announcement.
    async fn handle_resolved_service(&self, info: &ResolvedService) {
        let node_id = match info.get_property_val_str("node_id") {
            Some(id) if !id.trim().is_empty() => id.trim().to_string(),
            _ => return,
        };

        // Ignore self announcement
        if node_id == self.identity.node_id {
            return;
        }

        let alias = info
            .get_property_val_str("alias")
            .unwrap_or("unknown-node")
            .to_string();
        let node_urn = info
            .get_property_val_str("node_urn")
            .unwrap_or(&format!("{NODE_URN_PREFIX}{node_id}"))
            .to_string();
        let port: u16 = match info
            .get_property_val_str("port")
            .and_then(|p| p.parse().ok())
        {
            Some(p) => p,
            None => info.get_port(),
        };
        let caps: Vec<String> = info
            .get_property_val_str("caps")
            .map(|s| {
                s.split(',')
                    .filter(|c| !c.is_empty())
                    .map(|c| c.to_string())
                    .collect()
            })
            .unwrap_or_default();
        let beacon = match parse_beacon_txt_fields(RawBeaconTxt {
            node_id: &node_id,
            node_urn: &node_urn,
            alias: &alias,
            port,
            caps: caps.clone(),
            raw_proto: info.get_property_val_str("proto"),
            raw_sig: info.get_property_val_str("sig"),
            raw_ts: info.get_property_val_str("ts"),
        }) {
            Ok(b) => b,
            Err(err) => {
                crate::log_lifecycle!(
                    warn,
                    "[mesh-discovery] Rejected mDNS beacon from '{}' ({}): [{}] {}",
                    sanitize_alias(&alias),
                    public_fingerprint(&node_id),
                    err.reason,
                    err.detail
                );
                self.pairing_state
                    .rejections()
                    .record(&alias, &node_id, err.reason, err.detail)
                    .await;
                return;
            }
        };

        // Cryptographically verify beacon payload (allow 120s for DNS-SD caching TTL)
        if !self
            .verify_and_record_beacon(&beacon, Some(120), "mDNS")
            .await
        {
            return;
        }

        // Collect resolved IP addresses
        let mut endpoints = Vec::new();
        for addr in info.get_addresses() {
            match addr.to_ip_addr() {
                IpAddr::V4(v4) => {
                    if !v4.is_loopback() && !v4.is_unspecified() {
                        endpoints.push(format!("{v4}:{port}"));
                    }
                }
                IpAddr::V6(v6) => {
                    if !v6.is_loopback() && !v6.is_unspecified() {
                        endpoints.push(format!("[{v6}]:{port}"));
                    }
                }
            }
        }

        // If no non-loopback addresses were found, fall back to loopback if available
        if endpoints.is_empty() {
            for addr in info.get_addresses() {
                let ip = addr.to_ip_addr();
                if !ip.is_unspecified() {
                    endpoints.push(match ip {
                        IpAddr::V4(v4) => format!("{v4}:{port}"),
                        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
                    });
                }
            }
        }

        if endpoints.is_empty() {
            endpoints.push(format!("{}:{}", info.get_hostname(), port));
        }

        self.process_discovered_peer(node_id, node_urn, alias, endpoints, caps)
            .await;
    }

    /// Core processing pipeline for discovered peers (shared by mDNS and UDP multicast).
    pub async fn process_discovered_peer(
        &self,
        node_id: String,
        node_urn: String,
        alias: String,
        endpoints: Vec<String>,
        capabilities: Vec<String>,
    ) {
        let now = now_secs();
        // Peer-supplied alias must not reach log lines raw (log spoofing via
        // embedded control chars, #997); storage keeps the raw value.
        let clean_alias = sanitize_alias(&alias);
        let (is_pinned, is_blocked) = {
            let reg = self.registry.read().await;
            (reg.get_peer(&node_id).is_some(), reg.is_blocked(&node_id))
        };

        let peer = DiscoveredPeer {
            node_id: node_id.clone(),
            node_urn: node_urn.clone(),
            alias: alias.clone(),
            endpoints: endpoints.clone(),
            capabilities,
            last_seen_at: now,
            is_pinned,
            is_blocked,
            reachability: ReachabilityStatus::Unchecked,
            last_verified_at: None,
            reachable_endpoint: None,
        };

        self.pairing_state.record_peer(peer).await;

        if is_blocked {
            return;
        }

        if is_pinned {
            // Update known endpoints in registry
            {
                let mut reg = self.registry.write().await;
                if let Some(primary_ep) = endpoints.first() {
                    let _ = reg.record_heartbeat(&node_id, Some(primary_ep));
                }
            }

            // Zero-touch background auto-connect if no session is active
            if let Some(ref srv) = self.transport_server {
                let is_already_active = srv
                    .state
                    .active_sessions
                    .read()
                    .await
                    .contains_key(&node_id);

                if !is_already_active {
                    if let Some(endpoint) = endpoints.first() {
                        let ep = endpoint.clone();
                        let id = self.identity.clone();
                        let reg = self.registry.clone();
                        let srv_clone = srv.clone();
                        let n_id = node_id.clone();
                        let a_name = clean_alias.clone();

                        tokio::spawn(async move {
                            // Deterministic tie-breaking: higher node_id yields 150ms to let lower node_id dial
                            if id.node_id > n_id {
                                tokio::time::sleep(Duration::from_millis(150)).await;
                                if srv_clone
                                    .state
                                    .active_sessions
                                    .read()
                                    .await
                                    .contains_key(&n_id)
                                {
                                    return;
                                }
                            }

                            let local_port = Some(srv_clone.local_addr.port());
                            match MeshClient::connect_stream_with_listen_port(
                                &ep, &id, reg, local_port,
                            )
                            .await
                            {
                                Ok((HandshakeOutcome::Established(session), stream_opt)) => {
                                    let session_arc = Arc::new(session);
                                    srv_clone
                                        .state
                                        .active_sessions
                                        .write()
                                        .await
                                        .insert(n_id.clone(), session_arc.clone());
                                    if let Some(stream) = stream_opt {
                                        let router_opt =
                                            srv_clone.state.stream_router.read().await.clone();
                                        if let Some(router) = router_opt {
                                            let epoch = router
                                                .attach(
                                                    n_id,
                                                    session_arc,
                                                    stream,
                                                    super::bridge::MeshSubscriptionFilter::all(),
                                                )
                                                .await;
                                            crate::log_lifecycle!(
                                                info,
                                                "[mesh-discovery] Auto-attached peer '{}' stream (epoch {epoch})",
                                                a_name
                                            );
                                        }
                                    }
                                    crate::log_lifecycle!(
                                        info,
                                        "[mesh-discovery] Zero-touch auto-connected to trusted LAN peer '{}' at {}",
                                        a_name,
                                        ep
                                    );
                                }
                                Ok((HandshakeOutcome::Quarantined { .. }, _)) => {}
                                Err(e) => {
                                    crate::log_lifecycle!(
                                        warn,
                                        "[mesh-discovery] Auto-connect attempt to '{}' at {} failed: {}",
                                        a_name,
                                        ep,
                                        e
                                    );
                                }
                            }
                        });
                    }
                }
            }
        } else {
            crate::log_lifecycle!(
                info,
                "[mesh-discovery] Discovered new Kervan peer on LAN: '{}' ({}) at {:?}",
                clean_alias,
                node_urn,
                endpoints
            );
        }
    }

    /// Background UDP multicast fallback loop.
    async fn run_multicast_loop(&self, multicast_addr: &str) {
        let channel = match MulticastBeaconChannel::bind(multicast_addr).await {
            Ok(c) => Arc::new(c),
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[mesh-discovery] UDP multicast fallback disabled: {e}"
                );
                return;
            }
        };

        let s_notify = self.shutdown_notify.clone();

        // 1. Broadcaster task
        let b_channel = channel.clone();
        let b_identity = self.identity.clone();
        let actual_port = self.transport_server.as_ref().map(|s| s.local_addr.port());
        let b_port = beacon_port(self.config.listen_port, actual_port);
        // The operator's heartbeat knob, not a second literal (15s when the key is absent).
        let b_heartbeat_secs = self.config.heartbeat_interval_secs.max(1);
        let b_caps = detect_system_capabilities(&self.config.capabilities);
        let b_notify = s_notify.clone();

        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(b_heartbeat_secs));
            loop {
                tokio::select! {
                    _ = b_notify.notified() => break,
                    _ = interval.tick() => {
                        if let Ok(beacon) = DiscoveryBeaconPayload::create(&b_identity, b_port, &b_caps) {
                            let _ = b_channel.send_beacon(&beacon).await;
                        }
                    }
                }
            }
        });

        // 2. Receiver task
        let r_channel = channel;
        loop {
            tokio::select! {
                _ = s_notify.notified() => break,
                recv_res = r_channel.recv_beacon() => {
                    match recv_res {
                        Ok((beacon, remote_addr)) => {
                            if beacon.node_id == self.identity.node_id {
                                continue;
                            }
                            if !self.verify_and_record_beacon(&beacon, None, "UDP multicast").await {
                                continue;
                            }
                            let endpoint = match remote_addr.ip() {
                                IpAddr::V4(v4) => format!("{v4}:{}", beacon.port),
                                IpAddr::V6(v6) => format!("[{v6}]:{}", beacon.port),
                            };
                            self.process_discovered_peer(
                                beacon.node_id,
                                beacon.node_urn,
                                beacon.alias,
                                vec![endpoint],
                                beacon.caps,
                            ).await;
                        }
                        Err(_) => {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                        }
                    }
                }
            }
        }
    }

    pub async fn verify_and_record_beacon(
        &self,
        beacon: &DiscoveryBeaconPayload,
        max_skew_secs: Option<u64>,
        source: &str,
    ) -> bool {
        super::beacon_txt::verify_and_record_beacon(
            self.pairing_state.rejections(),
            beacon,
            max_skew_secs,
            source,
        )
        .await
    }

    /// Returns bounded per-alias rejection counters collected since daemon startup (#914).
    pub async fn list_rejections(&self) -> Vec<BeaconRejectionSummary> {
        self.pairing_state.rejections().list().await
    }

    /// Whether the discovery service is actually running. `start` returns
    /// a stopped handle (no mDNS daemon, no browse/register tasks) when
    /// `discovery_enabled=false` or `discovery_mode="disabled"`, and that
    /// handle still lands in the stack — so handle presence alone must
    /// never be reported as "available"/running (#1299 M1 review).
    pub fn is_running(&self) -> bool {
        self.config.discovery_enabled
            && self.config.discovery_mode != "disabled"
            && self.mdns_daemon.is_some()
    }

    /// Returns list of all currently discovered peers on LAN.
    pub async fn list_discovered(&self) -> Vec<DiscoveredPeer> {
        self.pairing_state.list_discovered().await
    }

    /// Re-evaluates all previously discovered peers against the live registry.
    /// Triggered on registry hot-reload so newly pinned peers immediately activate
    /// zero-touch background connections without waiting for the next mDNS announcement.
    pub async fn reevaluate_discovered(&self) {
        let peers = self.pairing_state.list_discovered().await;
        for peer in peers {
            if !peer.is_pinned {
                let is_pinned = self.registry.read().await.get_peer(&peer.node_id).is_some();
                if is_pinned {
                    self.process_discovered_peer(
                        peer.node_id,
                        peer.node_urn,
                        peer.alias,
                        peer.endpoints,
                        peer.capabilities,
                    )
                    .await;
                }
            }
        }
    }

    /// Returns list of discovered peers, performing bounded TCP connect probes
    /// against advertised endpoints when `probe` is true.
    pub async fn scan_with_probe(
        &self,
        probe: bool,
        timeout_ms: Option<u64>,
    ) -> Vec<DiscoveredPeer> {
        let peers = self.pairing_state.list_discovered().await;
        if !probe || peers.is_empty() {
            return peers;
        }

        let timeout_duration = Duration::from_millis(
            timeout_ms
                .unwrap_or(DEFAULT_PROBE_TIMEOUT_MS)
                .clamp(MIN_PROBE_TIMEOUT_MS, MAX_PROBE_TIMEOUT_MS),
        );
        let semaphore = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_PROBES));

        let mut tasks = Vec::with_capacity(peers.len());
        for mut peer in peers {
            let sem = Arc::clone(&semaphore);
            tasks.push(tokio::spawn(async move {
                let now = now_secs();
                let mut reachable_ep = None;
                for ep in &peer.endpoints {
                    let _permit = sem.acquire().await.ok();
                    if probe_endpoint(ep, timeout_duration).await {
                        reachable_ep = Some(ep.clone());
                        break;
                    }
                }

                if let Some(ep) = reachable_ep {
                    peer.reachability = ReachabilityStatus::VerifiedReachable;
                    peer.reachable_endpoint = Some(ep);
                    peer.last_verified_at = Some(now);
                } else if peer.endpoints.is_empty() {
                    // Nothing was probed — report unchecked, not unreachable.
                    peer.reachability = ReachabilityStatus::Unchecked;
                    peer.reachable_endpoint = None;
                    peer.last_verified_at = None;
                } else {
                    peer.reachability = ReachabilityStatus::Unreachable;
                    peer.reachable_endpoint = None;
                    peer.last_verified_at = Some(now);
                }
                peer
            }));
        }

        let mut results = Vec::with_capacity(tasks.len());
        for task in tasks {
            if let Ok(probed_peer) = task.await {
                self.pairing_state
                    .update_reachability(
                        &probed_peer.node_id,
                        probed_peer.reachability,
                        probed_peer.reachable_endpoint.clone(),
                        probed_peer.last_verified_at.unwrap_or_else(now_secs),
                    )
                    .await;
                results.push(probed_peer);
            }
        }

        results
    }

    /// Resolves a discovered peer by alias, URN, node_id, or prefix; ambiguous matches error (#1197).
    pub async fn find_discovered(&self, query: &str) -> Result<Option<DiscoveredPeer>, String> {
        self.pairing_state.find_discovered(query).await
    }

    /// Shuts down the discovery manager and mDNS daemon.
    pub fn shutdown(&self) {
        self.shutdown_notify.notify_waiters();
        if let Some(ref daemon) = self.mdns_daemon {
            let _ = daemon.shutdown();
        }
    }
}

/// Default connect probe timeout in milliseconds per endpoint.
pub const DEFAULT_PROBE_TIMEOUT_MS: u64 = 1500;
/// Lower clamp for caller-supplied probe timeouts in milliseconds.
pub const MIN_PROBE_TIMEOUT_MS: u64 = 100;
/// Upper clamp for caller-supplied probe timeouts in milliseconds.
pub const MAX_PROBE_TIMEOUT_MS: u64 = 10_000;
/// Maximum number of concurrent outbound TCP probes.
pub const MAX_CONCURRENT_PROBES: usize = 16;

/// Bounded TCP connect probe against an endpoint.
/// Connect-only check; succeeds if TCP handshake completes within the timeout.
pub async fn probe_endpoint(endpoint: &str, timeout_duration: Duration) -> bool {
    tokio::time::timeout(timeout_duration, tokio::net::TcpStream::connect(endpoint))
        .await
        .map(|res| res.is_ok())
        .unwrap_or(false)
}
