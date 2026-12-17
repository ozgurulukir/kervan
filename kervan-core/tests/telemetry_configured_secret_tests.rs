//! Regression tests for #1187: configured exact secrets must not survive
//! telemetry persistence or the `telemetryEvents` read path.

use kervan_core::engine::telemetry::collector::TelemetryCollector;
use kervan_core::engine::telemetry::types::TurnOutcome;
use kervan_core::mesh::wire_scrubber::WireScrubber;
use tempfile::tempdir;

#[test]
fn configured_secret_is_scrubbed_on_write_and_read() {
    const SECRET: &str = "MYSECRET987";
    let dir = tempdir().unwrap();
    let mut collector = TelemetryCollector::with_path(&dir.path().join("telemetry.db")).unwrap();
    collector.set_scrubber(WireScrubber::new(&[SECRET.to_string()]));
    collector
        .record_turn_detailed_with_nudge(
            "session",
            1,
            1,
            0.0,
            1,
            TurnOutcome::Failed,
            Some(SECRET),
            &format!("model-{SECRET}"),
            vec![],
            None,
            None,
        )
        .unwrap();

    let page = collector.query_events(Some(10), None, None).unwrap();
    let serialized = serde_json::to_string(&page).unwrap();
    assert!(
        !serialized.contains(SECRET),
        "secret leaked via telemetry events"
    );
}

#[test]
fn telemetry_paths_use_installed_scrubber_not_default() {
    const COLLECTOR: &str = include_str!("../src/engine/telemetry/collector.rs");
    const EVENTS: &str = include_str!("../src/engine/telemetry/events.rs");
    const HEALTH: &str = include_str!("../src/engine/telemetry/tool_health_store.rs");
    const SHARED: &str = include_str!("../src/shared_client/telemetry.rs");
    assert!(COLLECTOR.contains("let scrubber = &self.scrubber;"));
    assert!(EVENTS.contains("scrubber: &WireScrubber,"));
    assert!(HEALTH.contains("scrubber: &WireScrubber,"));
    assert!(SHARED.contains(".wire_secret_values()"));
    assert!(!SHARED.contains("brand_home::state_path"));
}
