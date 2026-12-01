//! Regression guard & behavioral check for daemon structured logging (#801).
//!
//! Two checks live here:
//! 1. **Scoped structural lint**: asserts that production modules outside the
//!    explicit CLI output surfaces never invoke `eprintln!`. A source-text guard
//!    is appropriate here because runtime observability regressions come from
//!    newly added bare `eprintln!` calls in daemon modules (including below
//!    mid-file `#[cfg(test)]` blocks), while CLI subcommands intentionally
//!    keep command-result errors on `eprintln!` so `RUST_LOG` cannot suppress
//!    them.
//! 2. **Behavioral check**: asserts via real `tracing_subscriber` JSON and text
//!    layers that lifecycle events emit ISO-8601 timestamps on 100% of
//!    non-empty lines (`>= 99%` target) and preserve `session_id` / `client_id`
//!    correlation across a reconnect storm.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;

#[derive(Clone, Default)]
struct SharedBufWriter(Arc<Mutex<Vec<u8>>>);

impl SharedBufWriter {
    fn take_string(&self) -> String {
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let out = String::from_utf8_lossy(&guard).into_owned();
        guard.clear();
        out
    }
}

struct BufGuard(Arc<Mutex<Vec<u8>>>);

impl Write for BufGuard {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBufWriter {
    type Writer = BufGuard;

    fn make_writer(&'a self) -> Self::Writer {
        BufGuard(Arc::clone(&self.0))
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|e| panic!("read_dir {}: {e}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().and_then(|s| s.to_str()) == Some("tests") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if !name.ends_with("_tests.rs") && name != "tests.rs" && name != "test_support.rs" {
                out.push(path);
            }
        }
    }
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Scan a Rust file ignoring comments, string/raw-string/char literals, and
/// brace-balanced `#[cfg(test)]` items, returning `(line_number, byte_offset)`
/// of every remaining production `eprintln!` invocation.
fn find_production_eprintlns(src: &str) -> Vec<(usize, usize)> {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut hits = Vec::new();
    let mut i = 0usize;
    let mut line = 1usize;
    let mut depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut pending_cfg_test = false;
    let mut test_depth: Option<usize> = None;

    while i < len {
        let b = bytes[i];
        if b == b'\n' {
            line += 1;
            i += 1;
            continue;
        }
        // Line comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Nested block comment
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            let mut cdepth = 1usize;
            while i < len && cdepth > 0 {
                if bytes[i] == b'\n' {
                    line += 1;
                    i += 1;
                } else if bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
                    cdepth += 1;
                    i += 2;
                } else if bytes[i] == b'*' && i + 1 < len && bytes[i + 1] == b'/' {
                    cdepth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        // Raw string literal: r#"..."# or br#"..."#
        let raw_start =
            if b == b'r' && i + 1 < len && (bytes[i + 1] == b'"' || bytes[i + 1] == b'#') {
                Some(i + 1)
            } else if b == b'b'
                && i + 2 < len
                && bytes[i + 1] == b'r'
                && (bytes[i + 2] == b'"' || bytes[i + 2] == b'#')
            {
                Some(i + 2)
            } else {
                None
            };
        if let Some(mut j) = raw_start {
            if i == 0 || !is_ident_byte(bytes[i - 1]) {
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    i = j + 1;
                    while i < len {
                        if bytes[i] == b'\n' {
                            line += 1;
                        } else if bytes[i] == b'"' {
                            let mut matched = 0usize;
                            while matched < hashes
                                && i + 1 + matched < len
                                && bytes[i + 1 + matched] == b'#'
                            {
                                matched += 1;
                            }
                            if matched == hashes {
                                i += 1 + hashes;
                                break;
                            }
                        }
                        i += 1;
                    }
                    continue;
                }
            }
        }
        // Normal or byte string literal
        if b == b'"'
            || (b == b'b'
                && i + 1 < len
                && bytes[i + 1] == b'"'
                && (i == 0 || !is_ident_byte(bytes[i - 1])))
        {
            i += if b == b'b' { 2 } else { 1 };
            while i < len {
                if bytes[i] == b'\\' {
                    if i + 1 < len && bytes[i + 1] == b'\n' {
                        line += 1;
                    }
                    i += 2.min(len - i);
                    continue;
                }
                if bytes[i] == b'\n' {
                    line += 1;
                } else if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        // Char literal vs lifetime (`'a` vs `'x'` / `'─'` / `'\''` / `'\u{1F600}'`)
        if b == b'\'' {
            if let Some(ch) = src[i + 1..].chars().next() {
                let clen = ch.len_utf8();
                if ch != '\\' && ch != '\'' && i + 1 + clen < len && bytes[i + 1 + clen] == b'\'' {
                    i += 2 + clen;
                    continue;
                }
            }
            if i + 1 < len && bytes[i + 1] == b'\\' {
                let mut k = i + 2;
                while k < len && k < i + 16 && bytes[k] != b'\n' {
                    if bytes[k] == b'\'' {
                        k += 1;
                        break;
                    }
                    k += 1;
                }
                if k <= len && bytes[k - 1] == b'\'' {
                    i = k;
                    continue;
                }
            }
            i += 1;
            continue;
        }
        if b == b'[' {
            bracket_depth += 1;
            i += 1;
            continue;
        }
        if b == b']' {
            bracket_depth = bracket_depth.saturating_sub(1);
            i += 1;
            continue;
        }
        // Track #[cfg(test)] attribute outside test blocks
        if test_depth.is_none() && bytes[i..].starts_with(b"#[cfg(test)]") {
            pending_cfg_test = true;
            i += b"#[cfg(test)]".len();
            continue;
        }
        if b == b'{' {
            if pending_cfg_test && test_depth.is_none() {
                test_depth = Some(depth);
                pending_cfg_test = false;
            }
            depth += 1;
            i += 1;
            continue;
        }
        if b == b'}' {
            depth = depth.saturating_sub(1);
            if test_depth == Some(depth) {
                test_depth = None;
            }
            i += 1;
            continue;
        }
        if b == b';' && bracket_depth == 0 && pending_cfg_test && test_depth.is_none() {
            // e.g. `#[cfg(test)] #[path = "..."] mod tests;`
            pending_cfg_test = false;
            i += 1;
            continue;
        }
        if test_depth.is_none()
            && bytes[i..].starts_with(b"eprintln")
            && (i == 0 || !is_ident_byte(bytes[i - 1]))
        {
            let mut after = i + b"eprintln".len();
            while after < len && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after < len && bytes[after] == b'!' {
                hits.push((line, i));
                i = after + 1;
                continue;
            }
        }
        i += 1;
    }

    hits
}

fn is_cli_only_module(rel: &str) -> bool {
    matches!(
        rel,
        "bin/kervan-team.rs"
            | "mesh_cli.rs"
            | "skills_cli.rs"
            | "skills_install.rs"
            | "trust_cli.rs"
    ) || rel.starts_with("team_cli/")
}

#[test]
fn daemon_runtime_modules_use_structured_logging_instead_of_eprintln() {
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_root, &mut files);
    files.sort();

    let mut violations = Vec::new();
    for path in files {
        let rel = path
            .strip_prefix(&src_root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let src =
            fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let hits = find_production_eprintlns(&src);
        if hits.is_empty() {
            continue;
        }
        if is_cli_only_module(&rel) {
            continue;
        }
        if rel == "main.rs" {
            // Only the 6 synchronous pre-daemon CLI exit errors inside `main()`
            // before `bind_and_announce` may stay on eprintln!.
            let main_pos = src
                .find("async fn main()")
                .expect("main.rs must define async fn main()");
            let bind_pos = src
                .find("startup::bind_and_announce")
                .expect("main.rs must call startup::bind_and_announce");
            assert!(
                hits.len() <= 6,
                "main.rs gained unexpected eprintln! calls (expected <=6 pre-bind CLI exits, found {}): {:?}",
                hits.len(),
                hits
            );
            for (ln, offset) in hits {
                if offset < main_pos || offset >= bind_pos {
                    violations.push(format!("main.rs:{ln} (outside pre-bind main())"));
                }
            }
            continue;
        }
        for (ln, _) in hits {
            violations.push(format!("{rel}:{ln}"));
        }
    }

    assert!(
        violations.is_empty(),
        "Daemon runtime modules must emit structured logs via log_lifecycle! instead of bare eprintln! (#801):\n{}",
        violations.join("\n")
    );
}

#[test]
fn scanner_catches_production_eprintln_after_midfile_cfg_test_and_ignores_literals() {
    let sample = r###"
fn ok_fn() {
    // eprintln!("commented")
    let _s = "eprintln!(\"in string\")";
    let _r = r#"eprintln!("in raw string")"#;
    let _c = '{'; // unclosed-looking char literal
}
#[cfg(test)]
mod inline_tests {
    #[test]
    fn inside_test() {
        eprintln!("allowed inside cfg(test) with unicode …");
    }
}
fn leaky_daemon_fn() {
    eprintln!("real leak after mid-file cfg(test)");
}
"###;
    let hits = find_production_eprintlns(sample);
    assert_eq!(hits.len(), 1, "expected exactly one hit, got {hits:?}");
    assert_eq!(hits[0].0, 16);
}

#[test]
fn lifecycle_logs_emit_iso8601_timestamps_and_preserve_correlation_in_json_and_text() {
    let writer = SharedBufWriter::default();

    // 1. JSON mode (`KERVAN_LOG_FORMAT=json`)
    let json_sub = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("info"))
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .flatten_event(true)
                .with_writer(writer.clone()),
        );
    tracing::subscriber::with_default(json_sub, || {
        kervan_core::log_lifecycle!(
            info,
            session_id = %"sess-storm-1",
            client_id = 101u64,
            "Client connected"
        );
        kervan_core::log_lifecycle!(
            warn,
            session_id = %"sess-storm-1",
            client_id = 101u64,
            "Shared client 101 lagged by 3 events"
        );
        kervan_core::log_lifecycle!(
            info,
            session_id = %"sess-storm-1",
            client_id = 102u64,
            cwd = %"/tmp/ws",
            "Client connecting to session"
        );
    });
    let json_out = writer.take_string();
    let json_lines: Vec<&str> = json_out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(json_lines.len(), 3);
    for (idx, line) in json_lines.iter().enumerate() {
        let obj: serde_json::Value = serde_json::from_str(line).expect("JSON log line");
        let ts = obj["timestamp"].as_str().expect("timestamp field");
        chrono::DateTime::parse_from_rfc3339(ts).expect("valid ISO-8601 timestamp");
        assert_eq!(obj["kind"], "lifecycle");
        assert_eq!(obj["session_id"], "sess-storm-1");
        let expected_cid = if idx < 2 { 101 } else { 102 };
        assert_eq!(obj["client_id"], expected_cid);
    }

    // 2. Text mode
    let text_sub = tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new("info"))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(writer.clone()),
        );
    tracing::subscriber::with_default(text_sub, || {
        kervan_core::log_lifecycle!(
            info,
            session_id = %"sess-storm-1",
            client_id = 201u64,
            "Client disconnected"
        );
        kervan_core::log_lifecycle!(
            warn,
            session_id = %"sess-storm-1",
            client_id = 202u64,
            "[session-registry] WARNING: persisted session list failed: timeout"
        );
    });
    let text_out = writer.take_string();
    let text_lines: Vec<&str> = text_out.lines().filter(|l| !l.trim().is_empty()).collect();
    assert_eq!(text_lines.len(), 2);
    for line in &text_lines {
        let first_tok = line.split_whitespace().next().unwrap_or("");
        chrono::DateTime::parse_from_rfc3339(first_tok)
            .unwrap_or_else(|e| panic!("expected ISO-8601 prefix on '{line}': {e}"));
        assert!(line.contains("session_id=sess-storm-1"));
        assert!(line.contains("client_id="));
    }
}
