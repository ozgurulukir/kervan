//! Invariant: bidirectional slash-command parity between the Rust web mirror
//! and the TypeScript `CANONICAL_COMMAND_REGISTRY` (AGENTS.md §3.E).
//!
//! Adding a command to either side without the other fails this test, the same
//! way `kervan-core/tests/ipc_schema_parity.rs` guards the IPC method set.
//! Sanity bounds catch a parser/format drift without pinning a magic count.
//!
//! What this file actually pins: it executes the Rust `parse_command` and
//! reads the TypeScript sources as text. The parser-whitespace test below is
//! a Rust-behavior test plus a TS source-shape guard (the TS `parseCommand`
//! body must still split on `/\s/` and reject a lone `/`); it does not execute
//! TypeScript. TS-side `parseCommand` behavior is pinned by its own suite in
//! `ts-ipc/gateway/commandBridge.test.ts`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[test]
fn command_registry_matches_typescript_in_both_directions() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let rust_path = manifest_dir.join("src/commands/registry.rs");
    let ts_path = manifest_dir.join("../ts-ipc/gateway/commands/registry.ts");

    assert!(
        rust_path.exists(),
        "Rust registry must exist at {}",
        rust_path.display()
    );
    assert!(
        ts_path.exists(),
        "TypeScript registry must exist at {}",
        ts_path.display()
    );

    let rust_source = fs::read_to_string(&rust_path)
        .unwrap_or_else(|e| panic!("Failed to read registry.rs: {e}"))
        .replace("\r\n", "\n");
    let ts_source = fs::read_to_string(&ts_path)
        .unwrap_or_else(|e| panic!("Failed to read registry.ts: {e}"))
        .replace("\r\n", "\n");

    let rust_commands = parse_rust_registry(&rust_source);
    let ts_commands = parse_ts_registry(&ts_source);

    assert!(
        rust_commands.len() >= 30,
        "Suspiciously few Rust commands parsed ({}); registry format drift?",
        rust_commands.len()
    );
    assert!(
        ts_commands.len() >= 30,
        "Suspiciously few TypeScript commands parsed ({}); registry format drift?",
        ts_commands.len()
    );

    let missing_in_ts: Vec<_> = rust_commands.difference(&ts_commands).collect();
    let missing_in_rust: Vec<_> = ts_commands.difference(&rust_commands).collect();

    assert!(
        missing_in_ts.is_empty(),
        "Commands in Rust registry but missing in CANONICAL_COMMAND_REGISTRY: {missing_in_ts:?}"
    );
    assert!(
        missing_in_rust.is_empty(),
        "Commands in CANONICAL_COMMAND_REGISTRY but missing in Rust registry: {missing_in_rust:?}"
    );
}

/// Rust `parse_command` behavior for shared whitespace and lone-`/` cases,
/// plus a source-shape guard on the TypeScript SDK parser
/// (`ts-ipc/gateway/commandBridge.ts`) so a TS source regression fails this
/// test too (#1291). This executes Rust only; it does not run the TS parser —
/// TS behavior is pinned in `commandBridge.test.ts`.
#[test]
fn parser_whitespace_and_lone_slash_parity_with_typescript() {
    use kervan_web::commands::{is_registered_command, parse_command};

    for (input, expected) in [
        ("/model\ngpt-4o", Some(("/model", "gpt-4o"))),
        ("/model\tgpt-4o", Some(("/model", "gpt-4o"))),
        ("/model\r\ngpt-4o", Some(("/model", "gpt-4o"))),
        ("/model\u{85}gpt-4o", Some(("/model\u{85}gpt-4o", ""))),
        ("/task run some task", Some(("/task", "run some task"))),
        ("  /tools", None),
        ("/", None),
        ("/ args", None),
        ("/\targs", None),
        ("not a command", None),
    ] {
        let actual = parse_command(input).map(|p| (p.command, p.args));
        assert_eq!(
            actual,
            expected.map(|(command, args)| (command.to_owned(), args.to_owned())),
            "input: {input:?}"
        );
    }
    assert!(!is_registered_command("/"));

    let bridge = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ts-ipc/gateway/commandBridge.ts"),
    )
    .expect("read commandBridge.ts");
    let parser = bridge
        .split("export function parseCommand(")
        .nth(1)
        .expect("parseCommand declaration not found")
        .split("\n}\n")
        .next()
        .expect("parseCommand body not found");
    assert!(
        parser.contains("/\\s/"),
        "TS parseCommand must split on any whitespace"
    );
    assert!(
        parser.contains("name === \"/\""),
        "TS parseCommand must reject a lone slash"
    );
}

/// Shared parser vectors (#1316) consumed by both Rust `parse_command` here
/// and TS `parseCommand` in `ts-ipc/gateway/commandBridge.test.ts`. A drift in
/// either parser against the fixture fails that language's suite.
#[test]
fn parser_shared_vectors_match_typescript() {
    use kervan_web::commands::parse_command;

    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/command_parity_vectors.json");
    let raw = fs::read_to_string(&path).expect("read shared command parity vectors");
    let vectors: Vec<serde_json::Value> = serde_json::from_str(&raw).expect("parse vectors");
    assert!(vectors.len() >= 15, "shared parity fixture too small");
    for vector in vectors {
        let input = vector[0].as_str().expect("vector input");
        let expected_command = vector[1].as_str();
        let expected_args = vector[2].as_str().unwrap_or("");
        let actual = parse_command(input).map(|p| (p.command, p.args));
        let expected = expected_command.map(|c| (c.to_owned(), expected_args.to_owned()));
        assert_eq!(actual, expected, "input: {input:?}");
    }
}

/// Read the `/...` strings out of `CANONICAL_COMMANDS`.
fn parse_rust_registry(source: &str) -> BTreeSet<String> {
    let declaration = source
        .find("pub const CANONICAL_COMMANDS")
        .expect("CANONICAL_COMMANDS declaration not found in registry.rs");
    let after = &source[declaration..];
    let open = after.find('[').expect("CANONICAL_COMMANDS opening bracket");
    let body = &after[open + 1..];
    let end = body.find("];").expect("CANONICAL_COMMANDS closing bracket");
    let mut commands = BTreeSet::new();
    for line in body[..end].lines() {
        let trimmed = line.trim().trim_end_matches(',');
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some(close) = rest.find('"') else {
            continue;
        };
        if rest[..close].starts_with('/') {
            commands.insert(rest[..close].to_owned());
        }
    }
    commands
}

/// Read the quoted keys of the `CANONICAL_COMMAND_REGISTRY` object. A quoted
/// usage continuation such as `"/projects [list|...]",` is not a key: keys are
/// followed by `:`, which this check requires.
fn parse_ts_registry(source: &str) -> BTreeSet<String> {
    let declaration = source
        .find("export const CANONICAL_COMMAND_REGISTRY")
        .expect("CANONICAL_COMMAND_REGISTRY declaration not found in registry.ts");
    let after = &source[declaration..];
    let open = after
        .find('{')
        .expect("CANONICAL_COMMAND_REGISTRY opening brace");
    let body = &after[open + 1..];
    let end = body
        .find("\n};")
        .expect("CANONICAL_COMMAND_REGISTRY closing brace");
    let mut commands = BTreeSet::new();
    for line in body[..end].lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix('"') else {
            continue;
        };
        let Some(close) = rest.find('"') else {
            continue;
        };
        let key = &rest[..close];
        if key.starts_with('/') && rest[close + 1..].trim_start().starts_with(':') {
            commands.insert(key.to_owned());
        }
    }
    commands
}
