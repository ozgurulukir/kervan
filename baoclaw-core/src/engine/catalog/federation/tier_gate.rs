//! Fleet visibility tier gate (#208 W6).
//!
//! Reuses the mesh trust-tier model — the same [`TrustTier`] enum and the
//! same [`TrustTier::rank`] ordering the mailbox delivery gate enforces — so
//! catalog exposure has no parallel ACL. An entry carries its gate as a
//! `min_viewer_tier` stamp in entry metadata (a TrustTier name). Unstamped
//! entries stay visible-with-origin to every paired peer (ADR #180 Phase-1
//! default). A malformed stamp fails CLOSED: an unreadable gate never makes
//! an entry more visible.

use crate::mesh::peers::TrustTier;

use std::str::FromStr as _;

/// Entry-metadata key holding the minimum viewer tier (a TrustTier name,
/// e.g. `"director"`). Absent means unrestricted fleet visibility.
pub const MIN_VIEWER_TIER_KEY: &str = "min_viewer_tier";

/// Parses an entry's `min_viewer_tier` stamp. `Ok(None)` = unstamped
/// (unrestricted); `Err` = present but malformed (must fail closed).
/// A JSON `null` counts as absent so `Option`-shaped producers serialize
/// cleanly.
pub fn parse_min_viewer_tier(metadata: &serde_json::Value) -> Result<Option<TrustTier>, String> {
    let Some(raw) = metadata.get(MIN_VIEWER_TIER_KEY).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let Some(name) = raw.as_str() else {
        return Err(format!("'{MIN_VIEWER_TIER_KEY}' stamp is not a string"));
    };
    let tier = TrustTier::from_str(name)
        .map_err(|e| format!("'{MIN_VIEWER_TIER_KEY}' stamp '{name}': {e}"))?;
    Ok(Some(tier))
}

/// True when an entry with this metadata may surface in `viewer`'s fleet
/// query results. Unstamped entries are visible to every paired peer
/// (Phase-1 default); stamped entries require the viewer's pinned tier to
/// outrank the stamp; malformed stamps hide the entry entirely. The
/// Untrusted tier (quarantined/revoked nodes) sees nothing, stamp or not —
/// defense in depth under the transport gate that already refuses them.
pub fn visible_to(metadata: &serde_json::Value, viewer: TrustTier) -> bool {
    if viewer == TrustTier::Untrusted {
        return false;
    }
    match parse_min_viewer_tier(metadata) {
        Ok(None) => true,
        Ok(Some(min)) => viewer.rank() >= min.rank(),
        Err(_) => false,
    }
}

/// Stamps a minimum viewer tier into entry metadata (producer-side helper).
pub fn stamp_min_viewer_tier(metadata: &mut serde_json::Value, tier: TrustTier) {
    if let Some(obj) = metadata.as_object_mut() {
        obj.insert(
            MIN_VIEWER_TIER_KEY.to_string(),
            serde_json::json!(tier.to_string()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamped(tier: &str) -> serde_json::Value {
        serde_json::json!({ MIN_VIEWER_TIER_KEY: tier })
    }

    /// Unstamped entries are visible to every paired peer, Observer
    /// included — the Phase-1 visible-with-origin default holds. A JSON
    /// `null` stamp counts as absent (Option-shaped producers), and the
    /// quarantined Untrusted tier sees nothing, stamp or not.
    #[test]
    fn t_unstamped_visible_to_all_tiers() {
        for meta in [
            serde_json::json!({}),
            serde_json::json!({ MIN_VIEWER_TIER_KEY: serde_json::Value::Null }),
        ] {
            for viewer in [
                TrustTier::Observer,
                TrustTier::Worker,
                TrustTier::Director,
                TrustTier::Admin,
            ] {
                assert!(visible_to(&meta, viewer), "{viewer:?} must see unstamped");
            }
            assert!(
                !visible_to(&meta, TrustTier::Untrusted),
                "Untrusted never sees fleet entries"
            );
        }
    }

    /// W6 core matrix: a director-stamped entry is absent for lower tiers
    /// and present for tier-authorized viewers.
    #[test]
    fn t_director_stamp_gates_by_viewer_tier() {
        let meta = stamped("director");
        assert!(
            !visible_to(&meta, TrustTier::Observer),
            "lower tier: absent"
        );
        assert!(!visible_to(&meta, TrustTier::Worker), "lower tier: absent");
        assert!(
            visible_to(&meta, TrustTier::Director),
            "authorized: present"
        );
        assert!(visible_to(&meta, TrustTier::Admin), "authorized: present");
    }

    /// Malformed stamps fail closed — an unreadable gate hides the entry
    /// rather than defaulting it open.
    #[test]
    fn t_malformed_stamp_fails_closed() {
        for meta in [
            stamped("not-a-tier"),
            serde_json::json!({ MIN_VIEWER_TIER_KEY: 42 }),
        ] {
            assert!(
                !visible_to(&meta, TrustTier::Admin),
                "malformed stamp must hide the entry: {meta}"
            );
        }
    }

    /// The stamp helper round-trips through the parser.
    #[test]
    fn t_stamp_roundtrip() {
        let mut meta = serde_json::json!({});
        stamp_min_viewer_tier(&mut meta, TrustTier::Director);
        assert_eq!(
            parse_min_viewer_tier(&meta).unwrap(),
            Some(TrustTier::Director)
        );
    }
}
