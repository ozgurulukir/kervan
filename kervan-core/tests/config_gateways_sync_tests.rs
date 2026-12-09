//! `sync_gateways` — the flat/nested bidirectional gateway-config reconcile (#965).
//!
//! Every config entry point (`load_config_from`, `load_hierarchical_config`,
//! `reload_config_from_path`, `apply_config_mutation`) runs this reconciler, so
//! its precedence rules are load-bearing for all five config tiers: the flat
//! top-level fields win when present, a non-default nested `gateways.*`
//! back-fills an absent flat field, and `web` merges per field instead of
//! whole-struct. Pure function, no I/O, no env — each case is a hand-built
//! `KervanConfig`.

use kervan_core::config::{
    sync_gateways, FeishuConfig, KervanConfig, TelegramConfig, WebConfig, WhatsAppConfig,
};

#[test]
fn flat_present_wins_and_populates_nested() {
    let mut c = KervanConfig::default();
    let tg = TelegramConfig {
        token: Some("flat-token".into()),
        ..Default::default()
    };
    c.telegram = Some(tg.clone());
    // A stale nested value (e.g. left by an older save) must lose to the flat field.
    c.gateways.telegram = TelegramConfig {
        token: Some("stale-nested".into()),
        ..Default::default()
    };
    sync_gateways(&mut c);
    assert_eq!(c.gateways.telegram, tg);
    assert_eq!(c.telegram, Some(tg));
}

#[test]
fn nested_non_default_backfills_absent_flat() {
    let mut c = KervanConfig::default();
    let feishu = FeishuConfig {
        app_id: Some("nested-app".into()),
        ..Default::default()
    };
    c.feishu = None;
    c.gateways.feishu = feishu.clone();
    sync_gateways(&mut c);
    assert_eq!(c.feishu, Some(feishu));
}

#[test]
fn default_nested_with_absent_flat_stays_none() {
    // A nested struct equal to its default carries no information; back-filling
    // the flat field from it would invent config the operator never wrote.
    let mut c = KervanConfig {
        whatsapp: None,
        ..KervanConfig::default()
    };
    c.gateways.whatsapp = WhatsAppConfig::default();
    sync_gateways(&mut c);
    assert!(c.whatsapp.is_none());
}

#[test]
fn web_merges_per_field_with_nested_filling_gaps() {
    // Setting `gateways.web.allowed_roots` alongside a flat `web.token` must
    // keep both: the merge is per field, not whole-struct either way.
    let mut c = KervanConfig {
        web: Some(WebConfig {
            token: Some("flat-token".into()),
            ..Default::default()
        }),
        ..KervanConfig::default()
    };
    c.gateways.web = WebConfig {
        token: Some("nested-token".into()),
        host: Some("127.0.0.1".into()),
        allowed_roots: vec!["/srv/kervan".into()],
        ..Default::default()
    };
    sync_gateways(&mut c);
    let flat = c.web.clone().unwrap();
    assert_eq!(flat.token.as_deref(), Some("flat-token"));
    assert_eq!(flat.host.as_deref(), Some("127.0.0.1"));
    assert_eq!(flat.allowed_roots, vec!["/srv/kervan".to_string()]);
    // The nested struct is rewritten to the merged flat value, so a save
    // round-trip cannot resurrect the divergent nested token.
    assert_eq!(c.gateways.web, flat);
}

#[test]
fn absent_flat_web_backfills_from_non_default_nested() {
    let mut c = KervanConfig {
        web: None,
        ..KervanConfig::default()
    };
    c.gateways.web = WebConfig {
        port: Some(8123),
        ..Default::default()
    };
    sync_gateways(&mut c);
    assert_eq!(c.web.map(|w| w.port), Some(Some(8123)));
}

#[test]
fn all_default_config_is_untouched() {
    let mut c = KervanConfig::default();
    let before = c.clone();
    sync_gateways(&mut c);
    assert_eq!(c, before);
    assert!(c.telegram.is_none());
    assert!(c.feishu.is_none());
    assert!(c.whatsapp.is_none());
    assert!(c.web.is_none());
}
