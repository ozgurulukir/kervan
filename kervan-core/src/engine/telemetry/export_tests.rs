use super::*;
use tempfile::tempdir;

fn setup_exporter() -> (TelemetryExporter, tempfile::TempDir) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("test_export.db");
    let collector = TelemetryCollector::with_path(&path).unwrap();

    // Seed some data
    collector
        .record_session("sess-1", 1700000000, 1700003600, 5, 1000, 0.01, 10, 2)
        .unwrap();
    collector
        .record_session("sess-2", 1700086400, 1700090000, 8, 1600, 0.02, 15, 3)
        .unwrap();

    (TelemetryExporter::new(collector), dir)
}

#[test]
fn test_export_json_no_path() {
    let (exporter, _dir) = setup_exporter();
    let json = exporter.export_json(None).unwrap();
    assert!(json.contains("sess-1"));
    assert!(json.contains("sess-2"));
    assert!(json.contains("\"total_turns\""));
}

#[test]
fn test_export_json_with_path() {
    let (exporter, _dir) = setup_exporter();
    let dir = tempdir().unwrap();
    let out_path = dir.path().join("export.json");
    let _json = exporter
        .export_json(Some(out_path.to_str().unwrap()))
        .unwrap();
    assert!(std::path::Path::new(out_path.to_str().unwrap()).exists());
}

#[test]
fn test_export_csv_no_path() {
    let (exporter, _dir) = setup_exporter();
    let csv = exporter.export_csv(None).unwrap();
    assert!(csv.contains("Daily Statistics"));
    assert!(csv.contains("Tool Usage"));
    assert!(csv.contains("sess-1"));
    assert!(csv.contains("sess-2"));
}

#[test]
fn test_export_csv_with_path() {
    let (exporter, _dir) = setup_exporter();
    let dir = tempdir().unwrap();
    let out_path = dir.path().join("export.csv");
    let _csv = exporter
        .export_csv(Some(out_path.to_str().unwrap()))
        .unwrap();
    assert!(std::path::Path::new(out_path.to_str().unwrap()).exists());
}

#[test]
fn test_export_summary() {
    let (exporter, _dir) = setup_exporter();
    let summary = exporter.export_summary().unwrap();
    assert!(summary.contains("Kervan Telemetry Summary"));
    assert!(summary.contains("## Overview"));
    assert!(summary.contains("Total Turns"));
    assert!(summary.contains("Overview"));
    assert!(
        summary.contains("| TTFT p50 / p90 / p99 | n/a / n/a / n/a (0 samples) |"),
        "TTFT row renders n/a when the window has no samples: {summary}"
    );
}

#[test]
fn test_export_json_from_ref() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("ref_export.db");
    let collector = TelemetryCollector::with_path(&path).unwrap();
    collector
        .record_session("sess-ref", 1700000000, 1700003600, 2, 400, 0.01, 4, 1)
        .unwrap();
    let exporter = TelemetryExporter::from_ref(&collector);
    let json = exporter.export_json(None).unwrap();
    assert!(json.contains("sess-ref"));
}

#[test]
fn test_format_number() {
    assert_eq!(format_number(5.0), "5");
    assert_eq!(format_number(1500.0), "1.5K");
    assert_eq!(format_number(2_500_000.0), "2.5M");
}
