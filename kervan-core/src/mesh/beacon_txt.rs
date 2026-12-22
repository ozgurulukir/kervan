// RFC 6763 DNS-SD TXT codec & tracked discovery verification (#914).

use super::beacon::DiscoveryBeaconPayload;
use super::beacon_diagnostics::{
    public_fingerprint, sanitize_alias, sanitize_detail, verify_beacon_detailed,
    BeaconRejectionError, BeaconRejectionReason, BeaconRejectionTracker, BEACON_WIRE_PROTO,
};
use std::collections::HashMap;
use std::io;

/// Builds the RFC 6763 DNS-SD TXT map carrying `proto` plus signed fields.
pub fn beacon_to_txt_properties(beacon: DiscoveryBeaconPayload) -> HashMap<String, String> {
    let mut props = HashMap::new();
    props.insert(
        "proto".to_string(),
        beacon.proto.unwrap_or(BEACON_WIRE_PROTO).to_string(),
    );
    props.insert("node_id".to_string(), beacon.node_id);
    props.insert("node_urn".to_string(), beacon.node_urn);
    props.insert("alias".to_string(), beacon.alias);
    props.insert("port".to_string(), beacon.port.to_string());
    props.insert("caps".to_string(), beacon.caps.join(","));
    props.insert("sig".to_string(), beacon.sig);
    props.insert("ts".to_string(), beacon.ts.to_string());
    props
}

/// Verifies `beacon` with `verify_beacon_detailed`, logging and counting any
/// rejection in `tracker` (shared across mDNS and UDP multicast handlers, #914).
pub async fn verify_and_record_beacon(
    tracker: &BeaconRejectionTracker,
    beacon: &DiscoveryBeaconPayload,
    max_skew_secs: Option<u64>,
    source: &str,
) -> bool {
    match verify_beacon_detailed(beacon, max_skew_secs) {
        Ok(_) => true,
        Err(err) => {
            crate::log_lifecycle!(
                warn,
                "[mesh-discovery] Rejected {source} beacon from '{}' ({}): [{}] {}",
                sanitize_alias(&beacon.alias),
                public_fingerprint(&beacon.node_id),
                err.reason,
                err.detail
            );
            tracker
                .record(&beacon.alias, &beacon.node_id, err.reason, err.detail)
                .await;
            false
        }
    }
}

/// Raw TXT property inputs extracted from an mDNS resolved service (#914).
pub struct RawBeaconTxt<'a> {
    pub node_id: &'a str,
    pub node_urn: &'a str,
    pub alias: &'a str,
    pub port: u16,
    pub caps: Vec<String>,
    pub raw_proto: Option<&'a str>,
    pub raw_sig: Option<&'a str>,
    pub raw_ts: Option<&'a str>,
}

/// Parses mDNS TXT properties into a `DiscoveryBeaconPayload` or returns a typed
/// `Parse` rejection error (so missing/corrupt `proto`/`ts`/`sig` are counted).
pub fn parse_beacon_txt_fields(
    input: RawBeaconTxt<'_>,
) -> Result<DiscoveryBeaconPayload, BeaconRejectionError> {
    let parse_err = |detail: String| BeaconRejectionError {
        reason: BeaconRejectionReason::Parse,
        detail: sanitize_detail(detail),
        io_kind: io::ErrorKind::InvalidData,
    };
    let proto = match input.raw_proto {
        Some(raw) => Some(
            raw.trim()
                .parse::<u8>()
                .map_err(|_| parse_err(format!("Invalid TXT proto value '{raw}'")))?,
        ),
        None => None,
    };
    let sig = input
        .raw_sig
        .map(|s| s.trim().to_string())
        .ok_or_else(|| parse_err("Missing TXT sig".to_string()))?;
    let ts = input
        .raw_ts
        .and_then(|t| t.trim().parse::<u64>().ok())
        .ok_or_else(|| parse_err("Missing or invalid TXT ts".to_string()))?;

    Ok(DiscoveryBeaconPayload {
        v: 1,
        proto,
        node_id: input.node_id.to_string(),
        node_urn: input.node_urn.to_string(),
        alias: input.alias.to_string(),
        port: input.port,
        caps: input.caps,
        ts,
        sig,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_proto_ts_and_sig_txt_fields() {
        let beacon = parse_beacon_txt_fields(RawBeaconTxt {
            node_id: "node",
            node_urn: "urn:kervan:mesh:node",
            alias: "alias",
            port: 1234,
            caps: vec![],
            raw_proto: Some(" 1 "),
            raw_sig: Some(" deadbeef "),
            raw_ts: Some(" 1700000000 "),
        })
        .unwrap();
        assert_eq!(beacon.proto, Some(1));
        assert_eq!(beacon.sig, "deadbeef");
        assert_eq!(beacon.ts, 1_700_000_000);
    }
}
