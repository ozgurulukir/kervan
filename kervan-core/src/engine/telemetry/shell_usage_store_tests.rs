//! Shell-usage store tests (#886): vocabulary bounding, persistence, summarize, DLP.

use super::collector::TelemetryCollector;
use super::shell_usage_store::{bounded_program, summarize, SHELL_USAGE_PROGRAM_CAP};
use super::types::ShellUsageEntry;
use crate::engine::query_loop::telemetry_record::collect_shell_usage_entries;
use crate::engine::security::{shell_usage_of, SHAPE_PIPE};
use crate::mesh::wire_scrubber::WireScrubber;
use crate::tools::executor::ToolUseRequest;
use tempfile::tempdir;

#[test]
fn bounded_program_vocabulary() {
    let scrubber = WireScrubber::default();
    assert_eq!(bounded_program("git", &scrubber), "git");
    assert_eq!(bounded_program("git.exe", &scrubber), "git.exe");
    assert_eq!(bounded_program("MyTool", &scrubber), "other");
    assert_eq!(bounded_program("", &scrubber), "other");
    assert_eq!(bounded_program(&"a".repeat(33), &scrubber), "other");
    assert_eq!(bounded_program(r"C:\x\git.exe", &scrubber), "other");
    // Secret-shaped name: scrubbed to [REDACTED_SECRET], which fails the charset.
    assert_eq!(
        bounded_program("sk-abcdefghijklmnopqrstuvwx", &scrubber),
        "other"
    );
}

#[test]
fn shell_usage_accumulates_and_survives_reopen() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("t.db");
    {
        let c = TelemetryCollector::with_path(&path).unwrap();
        let batch = [("git".to_string(), 1u32), ("git".to_string(), 1u32)];
        c.save_shell_usage(&batch).unwrap();
        c.save_shell_usage(&batch).unwrap();
        c.flush();
        let rows = c.load_shell_usage(100).unwrap();
        assert_eq!(rows.len(), 1, "one (git, mask) row");
        assert_eq!(rows[0].program, "git");
        assert_eq!(rows[0].invocations, 4);
    }
    let reopened = TelemetryCollector::with_path(&path).unwrap();
    let rows = reopened.load_shell_usage(100).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].invocations, 4);
}

#[test]
fn summarize_counts_shape_by_program_occurrence() {
    let rows = vec![
        ShellUsageEntry {
            program: "git".into(),
            shape_mask: SHAPE_PIPE,
            invocations: 1,
        },
        ShellUsageEntry {
            program: "head".into(),
            shape_mask: SHAPE_PIPE,
            invocations: 1,
        },
    ];
    let value = summarize(&rows, SHELL_USAGE_PROGRAM_CAP);
    let pipe = value["shapes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["shape"] == "pipe")
        .expect("pipe shape present");
    // 2 program-occurrences, not 1 Shell call.
    assert_eq!(pipe["invocations"], 2);
    let programs = value["programs"].as_array().unwrap();
    assert_eq!(programs.len(), 2);
    assert!(programs.iter().any(|p| p["program"] == "git"));
    assert!(programs.iter().any(|p| p["program"] == "head"));
}

#[test]
fn summarize_caps_programs() {
    let rows: Vec<ShellUsageEntry> = (0..60)
        .map(|i| ShellUsageEntry {
            program: format!("p{i:02}"),
            shape_mask: 0,
            invocations: 1,
        })
        .collect();
    let value = summarize(&rows, SHELL_USAGE_PROGRAM_CAP);
    assert_eq!(value["programs"].as_array().unwrap().len(), 50);
}

#[test]
fn shell_usage_dlp_sentinel_argv0_absent() {
    let sentinel = "sk-abcdefghijklmnopqrstuvwx";
    let (programs, _) = shell_usage_of(&format!("{sentinel} run"));
    assert_eq!(programs, vec![sentinel.to_string()]);

    // Direct gate: a secret-shaped name collapses to `other`.
    let scrubber = WireScrubber::default();
    assert_eq!(
        bounded_program(&programs[0], &scrubber),
        "other",
        "secret-shaped argv0 collapses to other"
    );

    // End-to-end production pipeline: tool-use -> entries -> save -> DB bytes.
    let uses = [ToolUseRequest {
        id: "tu".into(),
        name: "Shell".into(),
        input: serde_json::json!({ "command": format!("{sentinel} run") }),
    }];
    let entries = collect_shell_usage_entries(&uses, None);
    let dir = tempdir().unwrap();
    let collect = TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap();
    collect.save_shell_usage(&entries).unwrap();
    collect.flush();
    let bytes = std::fs::read(collect.db_path()).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains(sentinel),
        "sentinel argv0 bytes must never reach the database"
    );
    let loaded = collect.load_shell_usage(100).unwrap();
    assert!(
        loaded.iter().all(|r| r.program != sentinel),
        "no loaded program may equal the raw sentinel"
    );
    assert!(loaded.iter().any(|r| r.program == "other"));
}

#[test]
fn shell_usage_dlp_heredoc_body_absent_from_db() {
    // A charset-clean, NOT secret-shaped token line-initial in a heredoc body:
    // the exact shape the vocabulary bound and the pattern scrubber both miss,
    // so only the body-strip itself can keep it out of the database.
    let body_secret = "correct-horse-battery-staple";
    let cmd = format!("cat > /tmp/p <<EOF\n{body_secret}\nEOF\ngit status");
    let (programs, _) = shell_usage_of(&cmd);
    assert!(
        !programs.iter().any(|p| p.contains("horse")),
        "heredoc body tokens must not be counted: {programs:?}"
    );
    assert_eq!(programs, vec!["cat".to_string(), "git".to_string()]);

    // End-to-end production pipeline: tool-use -> entries -> save -> DB bytes.
    let uses = [ToolUseRequest {
        id: "tu".into(),
        name: "Shell".into(),
        input: serde_json::json!({ "command": cmd }),
    }];
    let entries = collect_shell_usage_entries(&uses, None);
    let dir = tempdir().unwrap();
    let collect = TelemetryCollector::with_path(&dir.path().join("t.db")).unwrap();
    collect.save_shell_usage(&entries).unwrap();
    collect.flush();
    let bytes = std::fs::read(collect.db_path()).unwrap();
    assert!(
        !String::from_utf8_lossy(&bytes).contains(body_secret),
        "heredoc body bytes must never reach the database"
    );
}
