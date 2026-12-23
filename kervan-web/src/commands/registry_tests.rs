//! Tests for the canonical command registry mirror.

use super::{extract_bot_mention, is_registered_command, parse_command, CANONICAL_COMMANDS};

#[test]
fn parse_command_splits_name_and_arguments() {
    assert_eq!(parse_command("not a command"), None);
    assert_eq!(
        parse_command("/tools"),
        Some(super::ParsedCommand {
            command: "/tools".to_owned(),
            args: String::new(),
        })
    );
    assert_eq!(
        parse_command("/model gpt-4o"),
        Some(super::ParsedCommand {
            command: "/model".to_owned(),
            args: "gpt-4o".to_owned(),
        })
    );
    assert_eq!(
        parse_command("/task run some task"),
        Some(super::ParsedCommand {
            command: "/task".to_owned(),
            args: "run some task".to_owned(),
        })
    );
    assert_eq!(
        parse_command("/CAtalog decisions"),
        Some(super::ParsedCommand {
            command: "/catalog".to_owned(),
            args: "decisions".to_owned(),
        })
    );
    assert_eq!(
        parse_command("  /tools"),
        None,
        "leading whitespace is not a command"
    );
    assert_eq!(parse_command("/"), None, "lone slash is not a command");
    assert_eq!(parse_command("/ args"), None, "empty name is not a command");
    assert_eq!(
        parse_command("/\targs"),
        None,
        "empty name is not a command"
    );
}

#[test]
fn parse_command_splits_on_any_whitespace() {
    for (input, command, args) in [
        ("/model\ngpt-4o", "/model", "gpt-4o"),
        ("/model\tgpt-4o", "/model", "gpt-4o"),
        ("/model\r\ngpt-4o", "/model", "gpt-4o"),
        ("/model\u{FEFF}gpt-4o", "/model", "gpt-4o"),
    ] {
        assert_eq!(
            parse_command(input),
            Some(super::ParsedCommand {
                command: command.to_owned(),
                args: args.to_owned(),
            }),
            "input: {input:?}"
        );
    }
}

#[test]
fn parse_command_does_not_split_on_nel_u0085() {
    // JS `\s` excludes U+0085 (NEL); Rust `char::is_whitespace` includes it,
    // so the Rust side must exclude it explicitly for parity.
    assert_eq!(
        parse_command("/model\u{85}gpt-4o"),
        Some(super::ParsedCommand {
            command: "/model\u{85}gpt-4o".to_owned(),
            args: String::new(),
        })
    );
}

#[test]
fn parse_command_strips_botname_suffix() {
    // #1307: Telegram group addressing `/model@kervan_bot` parses as `/model`,
    // mirroring the TS `parseCommand` (`@[a-z0-9_]+$` after lowercasing).
    for (input, command, args) in [
        ("/model@kervan_bot gpt-oss", "/model", "gpt-oss"),
        ("/model@kervan_bot", "/model", ""),
        ("/MODEL@Kervan_Bot gpt-oss", "/model", "gpt-oss"),
        // A bare trailing `@` has no suffix chars and is kept (TS parity).
        ("/model@ gpt-oss", "/model@", "gpt-oss"),
        // `@` mid-token with non-suffix chars after it is not stripped.
        ("/model@bot-x gpt-oss", "/model@bot-x", "gpt-oss"),
    ] {
        assert_eq!(
            parse_command(input),
            Some(super::ParsedCommand {
                command: command.to_owned(),
                args: args.to_owned(),
            }),
            "input: {input:?}"
        );
    }
    assert!(is_registered_command("/model@kervan_bot"));
}

#[test]
fn extract_bot_mention_matches_ts_semantics() {
    for (input, expected) in [
        ("/model@kervan_bot gpt-oss", Some("kervan_bot")),
        ("/MODEL@Other_Bot", Some("other_bot")),
        ("/model@bot@other x", Some("other")),
        ("/model gpt-oss", None),
        ("/model@", None),
        ("/model@bot-x gpt-oss", None),
        ("/@other_bot", None),
        ("  /model@other_bot", None),
        ("hello @other_bot", None),
    ] {
        assert_eq!(
            extract_bot_mention(input).as_deref(),
            expected,
            "input: {input:?}"
        );
    }
}

#[test]
fn is_registered_command_detects_known_commands_and_rejects_inherited_keys() {
    for command in [
        "/tools",
        "/compact",
        "/quit",
        "/projects",
        "/team",
        "/trust",
    ] {
        assert!(
            is_registered_command(command),
            "{command} must be registered"
        );
        assert!(is_registered_command(&format!("{command} args")));
    }
    for unknown in [
        "/unknown_foo",
        "toString",
        "constructor",
        "__proto__",
        "hasOwnProperty",
    ] {
        assert!(
            !is_registered_command(unknown),
            "{unknown} must not be registered"
        );
    }
}

#[test]
fn canonical_commands_are_unique_and_nonempty() {
    assert!(CANONICAL_COMMANDS.len() >= 30);
    let mut unique = std::collections::BTreeSet::new();
    for command in CANONICAL_COMMANDS {
        assert!(command.starts_with('/'));
        assert!(unique.insert(*command), "duplicate command: {command}");
    }
}
