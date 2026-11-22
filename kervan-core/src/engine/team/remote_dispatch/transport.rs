// 24E E1 transport resolution for one remote dispatch: ride an established
// Noise session when one exists, otherwise probe-gate the advertised
// endpoints so a stale mDNS entry fails in ~2s with a loud, actionable
// reason instead of burning the full handshake (or 30-minute dispatch)
// budget.

use super::RemoteNodeCapability;
use std::collections::HashSet;
use std::time::Duration;

/// Probe budget for the dispatch fallback-dial gate (24E E1). A stale advertised
/// endpoint must fail in ~2s with a loud, actionable reason instead of burning the
/// full 30s handshake budget (or, worst case, silently riding the 30-minute
/// dispatch timeout) before surfacing a generic error.
pub const DISPATCH_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Transport resolution verdict for one remote dispatch (24E E1).
///
/// Resolution order:
/// 1. An established Noise session exists for the target node (live entry in the
///    mesh stream router's connection table, surfaced via
///    `MeshTransportServer::list_active_peers`) => [`TransportResolution::RidingSession`].
///    Stream 0x05 dispatch frames then multiplex over that existing session exactly
///    the way mailbox (Stream 0x04) and abort (Stream 0x07) traffic already ride it —
///    `MeshStreamRouter::ensure_connection` short-circuits the dial when the
///    connection table hits.
/// 2. No live session: each advertised endpoint is TCP-probe-gated (bounded connect).
///    First endpoint that answers => [`TransportResolution::DialNeeded`] (the router
///    dials it and joins it to the same multiplexer).
/// 3. Every advertised endpoint failed the probe => [`TransportResolution::Unreachable`]
///    with a loud reason. The dispatch aborts before the expensive dial/timeout and the
///    failure is emitted on the `dispatch.remote` event feed with `ok=false`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransportResolution {
    /// Live Noise session for this peer: dispatch multiplexes over it (no dial).
    RidingSession,
    /// No live session; the endpoint answered the probe — dial it as fallback.
    DialNeeded(String),
    /// No live session and every advertised endpoint failed the probe.
    Unreachable { reason: String },
}

/// Builds the loud, actionable reason carried by [`TransportResolution::Unreachable`]
/// and propagated to both the `dispatch.remote` feed event (`ok=false` + `reason`)
/// and the returned `TeamError`. Shared so tests can pin the exact wording.
pub fn unreachable_reason(alias: &str, endpoints: &[String]) -> String {
    let endpoint_desc = if endpoints.is_empty() {
        "no advertised endpoint".to_string()
    } else {
        endpoints.join(", ")
    };
    format!(
        "node '{alias}' unreachable (probe failed on {endpoint_desc}); mesh peer may be offline \
         or behind NAT — check peer status/re-pair (outbound-first: peer dials HQ)"
    )
}

/// Resolves the transport for one dispatch to `peer` (24E E1 session-riding).
///
/// `established_node_ids` is the live established-session table (node ids with an
/// active transport session — the same source `build_node_capability_pool` uses for
/// `is_reachable`); `endpoints` are the peer's advertised dial endpoints from the
/// pinned registry. The probe reuses the bounded connect check from mesh discovery
/// (`probe_endpoint`) with a caller-supplied timeout (see [`DISPATCH_PROBE_TIMEOUT`]).
pub async fn resolve_transport(
    peer: &RemoteNodeCapability,
    established_node_ids: &HashSet<String>,
    endpoints: &[String],
    probe_timeout: Duration,
) -> TransportResolution {
    resolve_transport_with(peer, established_node_ids, endpoints, |endpoint| async move {
        crate::mesh::discovery::probe_endpoint(&endpoint, probe_timeout).await
    })
    .await
}

/// [`resolve_transport`] with an injectable probe, so concurrency behaviour can
/// be tested without depending on real network timeouts.
async fn resolve_transport_with<F, Fut>(
    peer: &RemoteNodeCapability,
    established_node_ids: &HashSet<String>,
    endpoints: &[String],
    probe: F,
) -> TransportResolution
where
    F: Fn(String) -> Fut + Clone,
    Fut: std::future::Future<Output = bool>,
{
    // 1. Session riding: a live connection to this node means Stream 0x05 frames
    //    multiplex over the existing Noise session — no dial, no probe needed.
    if established_node_ids.contains(&peer.node_id) {
        return TransportResolution::RidingSession;
    }
    // 2. Probe-gated fallback dial: fail fast (bounded) on stale endpoints instead of
    //    hanging the handshake budget against an offline/NATed peer. Probes run
    //    concurrently so N dead endpoints cost one probe window, not N (#609).
    //    `select_ok` cancels the remaining probes on the first success. The
    //    advertised endpoints are equivalent addresses for the same peer, not a
    //    priority list, so the fastest healthy one is a valid choice.
    if endpoints.is_empty() {
        return TransportResolution::Unreachable {
            reason: unreachable_reason(&peer.alias, endpoints),
        };
    }
    let probes = endpoints.iter().map(|endpoint| {
        let endpoint = endpoint.clone();
        let probe = probe.clone();
        Box::pin(async move {
            if probe(endpoint.clone()).await {
                Ok(endpoint)
            } else {
                Err(())
            }
        })
    });
    if let Ok((endpoint, _)) = futures::future::select_ok(probes).await {
        return TransportResolution::DialNeeded(endpoint);
    }
    // 3. Loud failure with an actionable reason (zero silent timeout).
    TransportResolution::Unreachable {
        reason: unreachable_reason(&peer.alias, endpoints),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::team::remote_dispatch::test_cap;

    /// 24E E1: a live established session for this node id resolves to RidingSession —
    /// the stale advertised endpoint must NOT be probed (no wasted connect budget).
    #[tokio::test]
    async fn t_riding_hit() {
        let established: HashSet<String> = HashSet::from(["nodeid123".to_string()]);
        let endpoints = vec!["127.0.0.1:1".to_string()];
        let resolution = resolve_transport(
            &test_cap(),
            &established,
            &endpoints,
            DISPATCH_PROBE_TIMEOUT,
        )
        .await;
        assert!(
            matches!(resolution, TransportResolution::RidingSession),
            "dead endpoint must not be probed when a session is established"
        );
    }

    /// 24E E1: stale endpoint fails the bounded probe => Unreachable with a loud reason
    /// naming the alias, the endpoint, and the outbound-first remedy.
    #[tokio::test]
    async fn t_probe_fail_unreachable() {
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec!["10.255.255.1:1".to_string()];
        let resolution = resolve_transport(
            &test_cap(),
            &established,
            &endpoints,
            DISPATCH_PROBE_TIMEOUT,
        )
        .await;
        match resolution {
            TransportResolution::Unreachable { reason } => {
                assert!(
                    reason.contains("laptop"),
                    "reason must name alias: {reason}"
                );
                assert!(
                    reason.contains("10.255.255.1:1"),
                    "reason must name endpoint: {reason}"
                );
                assert!(
                    reason.contains("outbound-first"),
                    "reason must carry remedy: {reason}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    /// 24E E1: no advertised endpoints => Unreachable with the explicit wording.
    #[tokio::test]
    async fn t_no_endpoints() {
        let established: HashSet<String> = HashSet::new();
        let endpoints: Vec<String> = vec![];
        let resolution = resolve_transport(
            &test_cap(),
            &established,
            &endpoints,
            DISPATCH_PROBE_TIMEOUT,
        )
        .await;
        match resolution {
            TransportResolution::Unreachable { reason } => {
                assert!(
                    reason.contains("no advertised endpoint"),
                    "reason: {reason}"
                );
            }
            other => panic!("expected Unreachable, got {other:?}"),
        }
    }

    /// 24E E1: an endpoint that answers the bounded probe => DialNeeded(endpoint).
    #[tokio::test]
    async fn t_probe_ok_dial() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr").to_string();
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec![addr.clone()];
        let resolution = resolve_transport(
            &test_cap(),
            &established,
            &endpoints,
            DISPATCH_PROBE_TIMEOUT,
        )
        .await;
        assert_eq!(resolution, TransportResolution::DialNeeded(addr));
    }

    /// #609: N dead endpoints must cost one probe window, not N sequential
    /// ones. The probe is injected so the assertion does not depend on how
    /// the host routes a particular unreachable address; the paused clock
    /// makes the timing deterministic.
    #[tokio::test(start_paused = true)]
    async fn t_probes_run_concurrently() {
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec!["10.0.0.1:1".to_string(), "10.0.0.2:1".to_string()];
        let outcome = tokio::time::timeout(
            Duration::from_millis(150),
            resolve_transport_with(&test_cap(), &established, &endpoints, |_| async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                false
            }),
        )
        .await;
        assert!(
            outcome.is_ok(),
            "two dead endpoints must be probed within one 100ms window, not two"
        );
        assert!(matches!(
            outcome.unwrap(),
            TransportResolution::Unreachable { .. }
        ));
    }

    /// A successful probe short-circuits the others; the healthy endpoint is
    /// returned even when slower endpoints are still pending.
    #[tokio::test(start_paused = true)]
    async fn t_first_successful_probe_wins() {
        let established: HashSet<String> = HashSet::new();
        let endpoints = vec!["10.0.0.1:1".to_string(), "10.0.0.2:2".to_string()];
        let resolution = resolve_transport_with(
            &test_cap(),
            &established,
            &endpoints,
            |endpoint| async move {
                if endpoint.ends_with(":2") {
                    true
                } else {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    false
                }
            },
        )
        .await;
        assert_eq!(
            resolution,
            TransportResolution::DialNeeded("10.0.0.2:2".to_string())
        );
    }

    /// 24E E1: the dispatch probe budget is a bounded 2s connect window.
    #[test]
    fn t_probe_timeout_const() {
        assert_eq!(DISPATCH_PROBE_TIMEOUT, Duration::from_secs(2));
    }

    /// 24E E1: a connect exceeding its timeout reports false (paused clock —
    /// deterministic, no wall-clock wait).
    #[tokio::test(start_paused = true)]
    async fn t_probe_false_paused() {
        assert!(
            !crate::mesh::discovery::probe_endpoint("10.255.255.1:1", Duration::from_millis(100))
                .await
        );
    }
}
