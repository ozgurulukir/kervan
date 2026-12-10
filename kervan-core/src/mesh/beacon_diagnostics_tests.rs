// Sibling test module for `beacon_diagnostics.rs` (#965): the rejection
// classifier and the bounded tracker had no direct tests. Fixtures reuse the
// `beacon.rs` pattern — a generated `NodeIdentity`, a genuinely signed
// `DiscoveryBeaconPayload`, then targeted tampering per classification branch,
// because `verify_beacon_detailed` must stay fail-closed on every one of them.

use super::super::identity::NodeIdentity;
use super::*;
use ed25519_dalek::Signer;

fn signed_beacon() -> (NodeIdentity, DiscoveryBeaconPayload) {
    let id = NodeIdentity::generate(Some("diag-node-01".to_string()));
    let caps = vec!["linux-x86_64".to_string()];
    let beacon = DiscoveryBeaconPayload::create(&id, 4242, &caps).expect("beacon");
    (id, beacon)
}

#[test]
fn sanitize_alias_strips_controls_and_bounds_length() {
    assert_eq!(sanitize_alias("  gpu-node  "), "gpu-node");
    assert_eq!(sanitize_alias("nod\u{0007}e-x"), "node-x");
    assert_eq!(sanitize_alias("   \u{001b} "), "unknown-node");
    // Log-spoofing payloads (#997): LF/ESC/DEL in a peer alias must not
    // survive into log lines.
    assert_eq!(sanitize_alias("evil\n[mesh] forged"), "evil[mesh] forged");
    assert_eq!(sanitize_alias("a\u{001b}[31mred\u{007f}"), "a[31mred");
    assert_eq!(sanitize_alias("\n\u{001b}\u{007f}"), "unknown-node");
    let long = "x".repeat(80);
    assert_eq!(sanitize_alias(&long), "x".repeat(MAX_ALIAS_CHARS));
}

#[test]
fn sanitize_alias_strips_bidi_and_separator_controls() {
    // Bidi controls (Cf) and line/paragraph separators (Zl/Zp) survive
    // `char::is_control` but spoof identity visually (#1004).
    for cp in [
        '\u{202A}',
        '\u{202B}',
        '\u{202D}',
        '\u{202E}',
        '\u{2066}',
        '\u{2067}',
        '\u{2068}',
        '\u{2069}',
        '\u{2028}',
        '\u{2029}',
        '\u{FEFF}',
        '\u{200B}',
        '\u{200E}',
        '\u{200F}',
        '\u{061C}',
        '\u{2060}',
        '\u{206A}',
        '\u{00AD}',
        '\u{E0020}',
    ] {
        let payload = format!("a{cp}b");
        assert_eq!(
            sanitize_alias(&payload),
            "ab",
            "U+{:04X} must be stripped",
            cp as u32
        );
    }
    // Trojan-source style override: "gpu" + RLO + "1-worker" reads reversed.
    assert_eq!(sanitize_alias("gpu\u{202E}1-worker"), "gpu1-worker");
    assert_eq!(sanitize_alias("a\u{202E}evil\u{202C}b"), "aevilb");
    assert_eq!(sanitize_alias("\u{FEFF}node\u{FEFF}"), "node");
    assert_eq!(sanitize_alias("a\u{2028}b\u{2029}c"), "abc");
    // All-bidi input falls back like all-control input.
    assert_eq!(sanitize_alias("\u{202E}\u{2066}\u{FEFF}"), "unknown-node");
    // Stripping happens before truncation: bidi chars do not eat the budget.
    let mut padded = "\u{202E}".repeat(10);
    padded.push_str(&"x".repeat(80));
    assert_eq!(sanitize_alias(&padded), "x".repeat(MAX_ALIAS_CHARS));
    // Legitimate non-ASCII aliases are preserved (denylist, not ASCII-only).
    assert_eq!(sanitize_alias("nœud-01"), "nœud-01");
    assert_eq!(sanitize_alias("节点-01"), "节点-01");
    // The sibling scrubbers share the predicate (#1004).
    assert_eq!(sanitize_detail("bad\u{202E}he\u{2028}x".into()), "badhex");
    assert_eq!(public_fingerprint("ab\u{2066}cd"), "abcd");
}

#[test]
fn public_fingerprint_takes_leading_fingerprint_chars() {
    let hex = "a".repeat(64);
    assert_eq!(public_fingerprint(&hex), "a".repeat(FINGERPRINT_HEX_LEN));
    assert_eq!(public_fingerprint("  "), "unknown");
    assert_eq!(public_fingerprint("bad\u{0000}id"), "badid");
}

#[tokio::test]
async fn verify_classifies_each_rejection_reason_fail_closed() {
    let (_id, beacon) = signed_beacon();

    // Valid beacon verifies.
    assert!(verify_beacon_detailed(&beacon, None).is_ok());

    // Wrong wire proto → Format (checked before anything else).
    let mut wrong_proto = beacon.clone();
    wrong_proto.proto = Some(BEACON_WIRE_PROTO - 1);
    let err = verify_beacon_detailed(&wrong_proto, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Format);
    assert!(err.detail.contains("upgrade peer"), "{}", err.detail);

    // Stale timestamp → Skew (signature not even reached).
    let mut stale = beacon.clone();
    stale.ts -= BEACON_MAX_SKEW_SECS * 2;
    let err = verify_beacon_detailed(&stale, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Skew);
    assert!(err.detail.contains("behind"), "{}", err.detail);

    // Non-hex node_id → Parse.
    let mut bad_id = beacon.clone();
    bad_id.node_id = "zz-not-hex".into();
    let err = verify_beacon_detailed(&bad_id, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Parse);

    // A signature from a different key (over this beacon's canonical bytes)
    // → Signature.
    let (other_id, _) = signed_beacon();
    let mut forged = beacon.clone();
    let forged_sig = other_id.signing_key().unwrap().sign(
        canonical_beacon_msg(
            &beacon.node_id,
            &beacon.alias,
            beacon.port,
            beacon.ts,
            &beacon.caps,
        )
        .as_bytes(),
    );
    forged.sig = BASE64.encode(forged_sig.to_bytes());
    let err = verify_beacon_detailed(&forged, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Signature);
    assert_eq!(err.io_kind, io::ErrorKind::PermissionDenied);
}

#[test]
fn beacon_node_urn_must_bind_to_node_id() {
    // #1020: the canonical message excludes `node_urn`, so a validly signed
    // beacon could otherwise carry a squatted/victim URN. Verification
    // derives the URN from the key bytes (as the Noise handshake does) and
    // rejects any mismatch as Format, before signature verification.
    let (_id, beacon) = signed_beacon();
    assert!(verify_beacon_detailed(&beacon, None).is_ok());

    let (other_id, _) = signed_beacon();
    let mut squatted = beacon.clone();
    squatted.node_urn = other_id.node_urn.clone();
    let err = verify_beacon_detailed(&squatted, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Format);
    assert!(err.detail.contains("node_urn"), "{}", err.detail);

    let mut garbage = beacon.clone();
    garbage.node_urn = "urn:kervan:node:not-hex".into();
    let err = verify_beacon_detailed(&garbage, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Format);

    // Derivation is from decoded bytes (lowercase hex), so an uppercase-hex
    // URN suffix does not match even though it decodes to the same key.
    let mut upper = beacon.clone();
    upper.node_urn = format!(
        "{}{}",
        "urn:kervan:node:",
        beacon.node_id.to_ascii_uppercase()
    );
    let err = verify_beacon_detailed(&upper, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Format);
}

#[test]
fn legacy_v2_signature_is_classified_format_not_forgery() {
    // A peer in possession of the key that signed a pre-v3 canonical format is
    // a version mismatch, not an attacker: the detail must say so.
    let (id, mut beacon) = signed_beacon();
    beacon.proto = Some(BEACON_WIRE_PROTO);
    let v2 = format!(
        "kervan:mesh:beacon:v2:{}:{}:{}:{}",
        beacon.node_id, beacon.alias, beacon.port, beacon.ts
    );
    let sig = id.signing_key().unwrap().sign(v2.as_bytes());
    beacon.sig = BASE64.encode(sig.to_bytes());
    let err = verify_beacon_detailed(&beacon, None).unwrap_err();
    assert_eq!(err.reason, BeaconRejectionReason::Format);
    assert!(err.detail.contains("v2"), "{}", err.detail);
}

#[tokio::test]
async fn tracker_accumulates_per_key_and_lists_sorted_by_recency() {
    let tracker = BeaconRejectionTracker::new();
    // Distinct timestamps via the clock seam (#989): with `record`'s 1s
    // granularity all entries would tie and an ascending sort would pass.
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Skew,
            "skew 90s".into(),
            100,
        )
        .await;
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Skew,
            "skew 95s".into(),
            110,
        )
        .await;
    // Different reason → a separate bucket, not an accumulation.
    tracker
        .record_at(
            "node-a",
            "aaaa1111ffff",
            BeaconRejectionReason::Signature,
            "bad sig".into(),
            120,
        )
        .await;
    // Different fingerprint → separate bucket.
    tracker
        .record_at(
            "node-a",
            "bbbb2222ffff",
            BeaconRejectionReason::Skew,
            "other node".into(),
            130,
        )
        .await;

    let list = tracker.list().await;
    assert_eq!(list.len(), 3);
    // Exact newest-first order (#989): a flip to ascending fails here
    // instead of hiding behind tied timestamps.
    let order: Vec<(String, BeaconRejectionReason, u64)> = list
        .iter()
        .map(|s| (s.fingerprint.clone(), s.reason, s.last_seen_at))
        .collect();
    assert_eq!(
        order,
        vec![
            ("bbbb2222ffff".to_string(), BeaconRejectionReason::Skew, 130),
            (
                "aaaa1111ffff".to_string(),
                BeaconRejectionReason::Signature,
                120
            ),
            ("aaaa1111ffff".to_string(), BeaconRejectionReason::Skew, 110),
        ]
    );
    let skew = list
        .iter()
        .find(|s| s.reason == BeaconRejectionReason::Skew && s.fingerprint == "aaaa1111ffff")
        .expect("skew bucket");
    assert_eq!(skew.count, 2);
    assert_eq!(skew.detail, "skew 95s");
    assert_eq!(skew.alias, "node-a");

    // Recording sanitizes the whole public identity surface (#989): alias,
    // fingerprint AND detail — scrubbing inside `record` means a future
    // caller cannot store raw control characters regardless of caller.
    tracker
        .record(
            "ev\u{0007}il ",
            "cccc3333ffff",
            BeaconRejectionReason::Parse,
            "bad\u{0001}he\u{001b}x\n\u{007f}".into(),
        )
        .await;
    let parsed = tracker
        .list()
        .await
        .into_iter()
        .find(|s| s.reason == BeaconRejectionReason::Parse)
        .expect("parse bucket");
    assert_eq!(parsed.alias, "evil");
    assert_eq!(parsed.fingerprint, "cccc3333ffff");
    assert_eq!(parsed.detail, "badhex");
}

#[tokio::test]
async fn tracker_is_bounded_under_alias_flood() {
    let tracker = BeaconRejectionTracker::new();
    // One distinct bucket beyond the bound must not grow daemon state.
    for i in 0..(MAX_BEACON_REJECTION_RECORDS + 1) {
        // Distinct timestamps (#989 seam) make the oldest-entry eviction
        // deterministic instead of depending on same-second ties.
        tracker
            .record_at(
                &format!("flood-{i:03}"),
                &format!("{i:012x}"),
                BeaconRejectionReason::Signature,
                "flood".into(),
                i as u64,
            )
            .await;
    }
    let list = tracker.list().await;
    assert_eq!(list.len(), MAX_BEACON_REJECTION_RECORDS);
    // The most recently recorded alias survives; the oldest (flood-000,
    // unique minimum timestamp) is the evicted victim.
    assert!(list
        .iter()
        .any(|s| s.alias == format!("flood-{:03}", MAX_BEACON_REJECTION_RECORDS)));
    assert!(!list.iter().any(|s| s.alias == "flood-000"));
}
