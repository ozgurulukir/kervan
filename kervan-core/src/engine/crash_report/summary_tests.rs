//! One file, one summary: name validation, the bounded read, scrub-then-cap.

use super::artifact::{clean, is_artifact_name};
use super::test_support::*;
use super::*;
use crate::mesh::wire_scrubber::WireScrubber;
use std::fs;
use tempfile::TempDir;

/// The credential the DLP tests plant. Long enough to match the `sk-` pattern.
const PLANTED_KEY: &str = "sk-abcdefghij0123456789ABCDEF";

#[test]
fn a_malformed_artifact_still_names_a_time_and_pid_from_its_name() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    fs::write(crash.join("20261130T210650.123Z-77.json"), "{not json").unwrap();

    let report = scan_dir(&crash);

    let summary = report.last_crash.expect("artifact still reported");
    assert_eq!(summary.pid, 77);
    assert_eq!(summary.timestamp, "20261130T210650.123Z");
    assert_eq!(summary.version, "unknown");
    assert_eq!(summary.message, "(panic message unavailable)");
}

#[test]
fn an_oversized_body_is_not_parsed() {
    // The read is capped, so a huge file falls back to the name instead of
    // being loaded and parsed on the boot path.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    fs::create_dir_all(&crash).unwrap();
    let huge = format!(
        "{{\"message\": \"{}\"}}",
        "x".repeat(MAX_ARTIFACT_BYTES as usize + 10)
    );
    fs::write(crash.join("20261130T210650.123Z-5.json"), huge).unwrap();

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert_eq!(summary.message, "(panic message unavailable)");
    assert_eq!(summary.pid, 5);
}

#[test]
fn the_message_is_one_capped_line() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let long = "x".repeat(MAX_MESSAGE_CHARS + 50);
    artifact(
        &crash,
        "20261130T210650.123Z",
        5,
        &format!("{long}\nsecond line"),
    );

    let summary = scan_dir(&crash).last_crash.unwrap();

    assert!(summary.message.ends_with('…'));
    assert_eq!(summary.message.chars().count(), MAX_MESSAGE_CHARS);
    assert!(!summary.message.contains('\n'));
}

#[test]
fn a_carriage_return_or_escape_sequence_cannot_repaint_the_line() {
    // `str::lines` splits on `\n` and `\r\n` only. A bare `\r`, an `ESC[2K`, a
    // vertical tab or a `U+2028` separator rewrites a terminal line or a
    // `journalctl` pane just as well, so the cut is at the first control
    // character and nothing after it can be painted.
    for poison in [
        "\r",
        "\u{1b}[2K",
        "\u{0b}",
        "\u{0c}",
        "\u{85}",
        "\u{2028}",
        "\u{2029}",
    ] {
        let cleaned = clean(
            &WireScrubber::default(),
            &format!("boom{poison}forged line"),
        )
        .expect("the prefix is a usable message");
        assert_eq!(
            cleaned, "boom",
            "{poison:?} must end the printable run, not continue it"
        );
    }
}

#[test]
fn a_message_that_starts_with_an_escape_sequence_is_unavailable() {
    // Dropping the controls one by one would print the tail of an escape
    // sequence (`[2Kforged`) as if it were the panic message.
    let scrubber = WireScrubber::default();
    assert_eq!(clean(&scrubber, "\u{1b}[2Kforged"), None);
    assert_eq!(clean(&scrubber, "\r\n\t  boom "), Some("boom".to_string()));
}

#[test]
fn a_credential_is_scrubbed_before_the_cap_can_cut_it_in_half() {
    // The DLP ordering claim, made falsifiable: the key starts 10 characters
    // before the cap, so capping first would leave `sk-abcdefg` behind — a
    // fragment no pattern recognises.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    // The key starts 10 characters before the cap (the space is what gives the
    // `sk-` pattern its word boundary).
    let message = format!("{} {PLANTED_KEY}", "y".repeat(MAX_MESSAGE_CHARS - 11));
    artifact(&crash, "20261130T210650.123Z", 7, &message);

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert!(
        summary.message.contains("[REDACTED"),
        "the marker survived (even if the cap clipped its tail): {}",
        summary.message
    );
    assert!(!summary.message.contains("sk-abc"), "key fragment survived");
    assert_eq!(summary.message.chars().count(), MAX_MESSAGE_CHARS);
}

#[test]
fn a_credential_in_a_short_message_is_scrubbed() {
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact(
        &crash,
        "20261130T210650.123Z",
        7,
        &format!("provider said: bad key {PLANTED_KEY}"),
    );

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert!(summary.message.contains("[REDACTED_SECRET]"));
    assert!(!summary.message.contains("sk-abc"));
}

#[test]
fn an_injected_version_or_timestamp_cannot_forge_a_journal_line() {
    // Both fields are copied out of an arbitrary on-disk file and land in the
    // journal as structured fields and in the pre-handshake payload.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    artifact_body(
        &crash,
        "20261130T210650.123Z",
        7,
        serde_json::json!({
            "message": "boom",
            "version": "2026.11.7\nFAKE-LOG-LINE-OPERATOR-ALERT",
            "pid": 7,
            "timestamp": format!("TTT\n{}", "t".repeat(MAX_MESSAGE_CHARS + 100)),
        }),
    );

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert_eq!(summary.version, "2026.11.7");
    assert!(summary.timestamp.starts_with("TTT"));
    assert!(summary.timestamp.chars().count() <= MAX_MESSAGE_CHARS);
    assert!(!summary.timestamp.contains('\n'));
}

#[test]
fn the_hooks_name_shape_is_the_only_artifact_shape() {
    assert!(is_artifact_name("20261130T210650.123Z-4242.json"));
    assert!(is_artifact_name("20260101T000000.000Z-1.json"));
    // A stray file, the marker itself, and near-misses of the real shape.
    for rejected in [
        "notes.json",
        "zzz.json",
        ".reported.json",
        "20261130T210650.123Z-4242.txt",
        "2026-11-30T21:06:50Z-4242.json",
        "20261130T21065.123Z-4242.json",
        "20261130T210650.123Z-.json",
        "20261130T210650.123Z-abc.json",
        "20261130T210650.123Z-+1.json",
        "20261130T210650.123Z-9999999999.json",
        "2026113T210650.123Z-4242.json",
    ] {
        assert!(!is_artifact_name(rejected), "{rejected} must not pass");
    }
}

#[test]
fn the_body_pid_wins_over_the_file_name_when_they_disagree() {
    // The hook writes `pid` as a JSON number; reading it as a string silently
    // fell back to the name for every real artifact. Pin the numeric read.
    let dir = TempDir::new().unwrap();
    let crash = dir.path().join("crash");
    let body = serde_json::json!({
        "message": "boom",
        "version": "2026.11.7",
        "pid": 4242u32,
        "timestamp": "2026-11-30T21:06:50+00:00",
    });
    artifact_body(&crash, "20261130T210650.123Z", 9999, body);

    let summary = scan_dir(&crash).last_crash.expect("artifact reported");

    assert_eq!(summary.pid, 4242, "the recorded body pid, not the name");
}

#[test]
fn a_line_that_is_only_whitespace_is_unavailable_not_empty() {
    let scrubber = WireScrubber::default();
    assert_eq!(clean(&scrubber, "   \n\n"), None);
    assert_eq!(clean(&scrubber, "boom\nsecond"), Some("boom".to_string()));
}

#[test]
fn the_cap_counts_the_ellipsis() {
    let scrubber = WireScrubber::default();
    let clean_line = clean(&scrubber, &"x".repeat(MAX_MESSAGE_CHARS + 50)).unwrap();
    assert_eq!(clean_line.chars().count(), MAX_MESSAGE_CHARS);
    assert!(clean_line.ends_with('…'));
}

#[test]
fn an_oversized_backtrace_still_preserves_the_message_and_version() {
    let dir = TempDir::new().unwrap();
    let _env = crate::brand_home::test_env::HomeEnv::new(Some(dir.path()), Some(dir.path()));
    let huge_backtrace = format!(
        "{}{}",
        "frame\n".repeat((MAX_ARTIFACT_BYTES as usize / 6) + 5000),
        "🦀".repeat(64)
    );
    let path = crate::logging::write_crash_artifact("boom past backtrace cap", &huge_backtrace)
        .expect("artifact written");
    assert!(std::fs::metadata(&path).unwrap().len() > MAX_ARTIFACT_BYTES);

    let summary = scan().last_crash.expect("artifact reported");
    assert_eq!(summary.message, "boom past backtrace cap");
    assert_eq!(summary.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(summary.pid, std::process::id());
}

#[test]
fn bidi_and_zero_width_format_controls_are_stripped() {
    let scrubber = WireScrubber::default();
    let cleaned = clean(
        &scrubber,
        "bad\u{202E}evil\u{202C}\u{200B}\u{2066}spoof\u{2069}\u{061C}\u{FEFF}",
    )
    .expect("visible text remains");
    assert_eq!(cleaned, "badevilspoof");
    assert_eq!(clean(&scrubber, "\u{202E}\u{200B}\u{FEFF}"), None);

    // A ZWSP, soft hyphen, or Unicode tag injected inside a secret cannot evade WireScrubber.
    for ch in ["\u{200B}", "\u{00AD}", "\u{E0020}"] {
        let obfuscated = format!("key sk-{ch}{}", &PLANTED_KEY[3..]);
        let scrubbed = clean(&scrubber, &obfuscated).unwrap();
        assert!(scrubbed.contains("[REDACTED_SECRET]"), "{scrubbed}");
    }
}
