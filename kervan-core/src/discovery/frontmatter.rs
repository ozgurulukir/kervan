//! Lenient YAML frontmatter parsing for skills (#323).
//!
//! Deliberately hand-rolled — NO new crate dependency:
//! - `Cargo.toml` has no YAML crate (config is JSON), and adding one for
//!   this would be the only YAML dep in the workspace;
//! - `serde_yaml` is archived upstream (supply-chain policy says no);
//! - strict YAML parsing is *worse* than a lenient one for the mandated
//!   compatibility rules: skills authored for other clients routinely
//!   contain technically-invalid YAML that their parsers accept by accident
//!   (the classic case is an unquoted value containing a colon —
//!   `description: Use when: doing X`). The Agent Skills implementation
//!   guide's remedy is "wrap such values in quotes or convert them to block
//!   scalars and retry"; this parser implements that remedy directly by
//!   splitting at the FIRST colon and keeping inner colons verbatim, and by
//!   supporting `>` / `|` block scalars natively.
//!
//! Validation policy (see `discovery::skills`): parse leniently, then
//! enforce only what is load-bearing — a directory-format skill without a
//! usable description is skipped with a diagnostic; name problems are
//! warn-and-load (cosmetic).

/// Hard cap on the catalog `name` field (agentskills.io spec). A longer
/// frontmatter name still LOADS (warn, not skip).
pub const MAX_NAME_LEN: usize = 64;

/// Hard cap on the catalog `description` field. Longer descriptions are
/// truncated, never skipped (a description is essential for disclosure, but
/// its tail is not load-bearing).
pub const MAX_DESCRIPTION_LEN: usize = 1024;

/// Cap on recorded unknown top-level scalar pairs, so a pathological file
/// cannot balloon the catalog entry.
const MAX_RAW_PAIRS: usize = 64;

/// Parsed frontmatter of a skill file (#323). `name` and `description` are
/// the load-bearing fields; unknown top-level scalars (`license`,
/// `compatibility`, `allowed-tools`, …) are kept read-through in
/// [`SkillFrontmatter::raw_pairs`] for downstream use (#324 filtering) —
/// cheap to record, no behavioral effect yet.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SkillFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    pub raw_pairs: Vec<(String, String)>,
}

impl SkillFrontmatter {
    /// Read-through accessor for optional scalar fields recorded in
    /// [`SkillFrontmatter::raw_pairs`] (`license`, `compatibility`,
    /// `allowed-tools`, …). Returns the first recorded pair with that key.
    pub fn optional_field(&self, key: &str) -> Option<&str> {
        self.raw_pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }
}

/// Split a skill file into `(yaml_block, body)`.
///
/// Frontmatter is recognized only when the first line is exactly `---`
/// (trailing whitespace tolerated). The block ends at the next line that is
/// exactly `---` or `...` (the YAML document terminator). Returns:
///
/// - `(Some(yaml), body)` — terminated block; `body` is everything after
///   the closing delimiter (empty when the delimiter ends the file);
/// - `(Some(rest), "")` — an UNTERMINATED block: lenient recovery parses
///   the remainder as YAML rather than losing it (a cross-client skill that
///   forgot the closing `---` keeps its name/description);
/// - `(None, content)` — no frontmatter at all; the whole content is body.
///
/// CRLF tolerant: `\r` is treated as trailing whitespace on every line.
pub fn split_frontmatter(content: &str) -> (Option<String>, &str) {
    let Some(nl) = content.find('\n') else {
        // Single-line file ("---" alone or plain body): no block.
        return (None, content);
    };
    if content[..nl].trim_end() != "---" {
        return (None, content);
    }
    let rest = &content[nl + 1..];
    let mut offset = 0usize;
    for line in rest.split('\n') {
        let trimmed = line.trim_end();
        if trimmed == "---" || trimmed == "..." {
            let yaml = normalize_block(&rest[..offset]);
            let body_start = (offset + line.len() + 1).min(rest.len());
            return (Some(yaml), &rest[body_start..]);
        }
        offset += line.len() + 1;
    }
    // Unterminated frontmatter: parse the remainder, no body.
    (Some(normalize_block(rest)), "")
}

/// Trim a raw YAML block and normalize away `\r` (CRLF tolerance): each
/// line loses its trailing whitespace, lines rejoin with `\n`.
fn normalize_block(block: &str) -> String {
    block
        .trim()
        .lines()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Parse a YAML block leniently into a [`SkillFrontmatter`].
///
/// Line-level rules (never fails; unparsable lines are skipped):
/// - only top-level `key: value` pairs are read (indented lines belong to
///   nested maps and are skipped — `metadata:` sub-keys never leak into
///   `raw_pairs`);
/// - `key: value` splits at the FIRST colon; unquoted values keep inner
///   colons verbatim (`description: Use when: doing X` survives — the
///   mandated cross-client fallback);
/// - one pair of matching surrounding quotes (`"` or `'`) is stripped;
///   anything inside, including YAML escapes, stays verbatim;
/// - `>` / `|` (with optional `-`/`+` chomping indicators) block scalars
///   are folded: following more-indented lines are joined with single
///   spaces (blank lines fold away);
/// - blank lines and `#` comments are skipped;
/// - empty values record as absent (an empty description stays `None`, so
///   the "missing or empty" rule treats both identically);
/// - unknown top-level scalars land in `raw_pairs`, capped at
///   [`MAX_RAW_PAIRS`] entries.
pub fn parse_lenient(yaml: &str) -> SkillFrontmatter {
    let mut fm = SkillFrontmatter::default();
    let mut lines = yaml.split('\n').peekable();

    while let Some(line) = lines.next() {
        // Nested-map / continuation lines: skipped (only block-scalar
        // bodies are consumed above, as part of their `>`/`|` key).
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        let trimmed = line.trim_end();
        let content_start = trimmed.trim_start();
        if content_start.is_empty() || content_start.starts_with('#') {
            continue;
        }
        let Some((key_raw, rest)) = trimmed.split_once(':') else {
            continue; // not a `key: value` line — skip leniently
        };
        let key = key_raw.trim();
        if key.is_empty() {
            continue;
        }
        let value_raw = rest.trim();

        let value = if is_block_scalar_indicator(value_raw) {
            fold_block_scalar(&mut lines)
        } else if value_raw.is_empty() {
            // Empty scalar or the parent key of a nested map: nothing to
            // record for either role.
            continue;
        } else {
            strip_one_quote_pair(value_raw).to_string()
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }

        match key {
            "name" if fm.name.is_none() => fm.name = Some(value.to_string()),
            "description" if fm.description.is_none() => {
                fm.description = Some(value.to_string());
            }
            _ => {
                if fm.raw_pairs.len() < MAX_RAW_PAIRS {
                    fm.raw_pairs.push((key.to_string(), value.to_string()));
                }
            }
        }
    }
    fm
}

/// `>` / `|` with optional chomping indicator (`-`, `+`).
fn is_block_scalar_indicator(value: &str) -> bool {
    matches!(value, ">" | "|" | ">-" | "|-" | ">+" | "|+")
}

/// Fold a block scalar: consume following indented (and blank) lines,
/// joining non-blank ones with single spaces. Blank lines fold away and a
/// dedented line terminates the scalar without being consumed.
fn fold_block_scalar(lines: &mut std::iter::Peekable<std::str::Split<'_, char>>) -> String {
    let mut parts: Vec<&str> = Vec::new();
    while let Some(next) = lines.peek() {
        let trimmed = next.trim();
        if trimmed.is_empty() {
            lines.next();
            continue;
        }
        if next.starts_with(' ') || next.starts_with('\t') {
            parts.push(trimmed);
            lines.next();
        } else {
            break;
        }
    }
    parts.join(" ")
}

/// Strip ONE pair of matching surrounding quotes (`"` or `'`). The inner
/// text stays verbatim (no escape processing — escapes are rare in skill
/// descriptions and keeping them byte-faithful beats half-correct
/// interpretation).
fn strip_one_quote_pair(value: &str) -> &str {
    let b = value.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[0] == b[b.len() - 1] {
        &value[1..b.len() - 1]
    } else {
        value
    }
}

/// Spec `name` charset check: 1–64 chars, lowercase ASCII alnum + hyphens,
/// no leading/trailing hyphen, no consecutive hyphens. Deliberately strict
/// about the charset so operators get warned, but callers LOAD anyway —
/// the guide deliberately relaxes these constraints for cross-client
/// compatibility (#323).
///
/// A name may carry ONE optional `namespace::` prefix (#386): plugin-installed
/// skills declare `name: stitch::extract-design-md` and are invoked by that
/// name, so rejecting the separator warned on every load. Both halves must
/// satisfy the bare charset rules on their own and the WHOLE name (separator
/// included) stays ≤ 64 chars. `a::b::c`, `::b`, `a::` and `a:b` remain
/// invalid, and a bare name is exactly as strict as before.
pub fn is_valid_skill_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty() || name.len() > MAX_NAME_LEN {
        return false;
    }
    match name.split_once("::") {
        // The leaf half of `a::b::c` still contains `::`, so it fails the
        // charset check below — a second separator needs no special case.
        Some((namespace, leaf)) => is_valid_name_segment(namespace) && is_valid_name_segment(leaf),
        None => is_valid_name_segment(name),
    }
}

/// One `namespace` or leaf segment of a skill name: 1+ chars, lowercase ASCII
/// alnum + hyphens, no leading/trailing hyphen, no consecutive hyphens.
fn is_valid_name_segment(segment: &str) -> bool {
    if segment.is_empty() || segment.starts_with('-') || segment.ends_with('-') {
        return false;
    }
    if segment.contains("--") {
        return false;
    }
    segment
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Clamp a description to the catalog cap ([`MAX_DESCRIPTION_LEN`]
/// characters — chars, not bytes, so multi-byte descriptions keep their
/// tail intact). Used on every catalog entry: over-length descriptions
/// truncate, never skip (#323 table).
pub fn clamp_description(description: &str) -> String {
    description
        .trim()
        .chars()
        .take(MAX_DESCRIPTION_LEN)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---- split_frontmatter ----------------------------------------------

    #[test]
    fn splits_terminated_block_and_body() {
        let content = "---\nname: x\ndescription: y\n---\n\n# Body\n\nText.\n";
        let (yaml, body) = split_frontmatter(content);
        assert_eq!(yaml.as_deref(), Some("name: x\ndescription: y"));
        assert_eq!(body, "\n# Body\n\nText.\n");
    }

    #[test]
    fn no_frontmatter_returns_whole_content_as_body() {
        let content = "# Just markdown\nno yaml here\n";
        let (yaml, body) = split_frontmatter(content);
        assert_eq!(yaml, None);
        assert_eq!(body, content);
    }

    #[test]
    fn first_line_must_be_exactly_three_dashes() {
        let (yaml, _) = split_frontmatter("----\nname: x\n");
        assert_eq!(yaml, None);
        let (yaml, _) = split_frontmatter(" ---\nname: x\n");
        assert_eq!(yaml, None);
    }

    #[test]
    fn missing_closing_delimiter_is_leniently_recovered() {
        let content = "---\nname: x\ndescription: forgot to close\n";
        let (yaml, body) = split_frontmatter(content);
        assert_eq!(
            yaml.as_deref(),
            Some("name: x\ndescription: forgot to close")
        );
        assert_eq!(body, "");
        let fm = parse_lenient(yaml.as_deref().unwrap());
        assert_eq!(fm.name.as_deref(), Some("x"));
        assert_eq!(fm.description.as_deref(), Some("forgot to close"));
    }

    #[test]
    fn yaml_document_terminator_dots_also_close_the_block() {
        let content = "---\nname: x\n...\nbody\n";
        let (yaml, body) = split_frontmatter(content);
        assert_eq!(yaml.as_deref(), Some("name: x"));
        assert_eq!(body, "body\n");
    }

    #[test]
    fn crlf_line_endings_are_tolerated() {
        let content = "---\r\nname: crlf-skill\r\ndescription: handles CRLF\r\n---\r\nbody\r\n";
        let (yaml, body) = split_frontmatter(content);
        assert_eq!(
            yaml.as_deref(),
            Some("name: crlf-skill\ndescription: handles CRLF")
        );
        assert!(body.starts_with("body"));
        let fm = parse_lenient(yaml.as_deref().unwrap());
        assert_eq!(fm.name.as_deref(), Some("crlf-skill"));
        assert_eq!(fm.description.as_deref(), Some("handles CRLF"));
    }

    // ---- parse_lenient: scalar values -----------------------------------

    #[test]
    fn parses_plain_and_quoted_values() {
        let fm = parse_lenient("name: plain-name\ndescription: \"quoted desc\"\nlicense: 'single'");
        assert_eq!(fm.name.as_deref(), Some("plain-name"));
        assert_eq!(fm.description.as_deref(), Some("quoted desc"));
        assert_eq!(fm.optional_field("license"), Some("single"));
    }

    #[test]
    fn unquoted_colon_in_value_survives_verbatim() {
        // THE regression guard (#323): technically-invalid YAML that other
        // clients accept by accident must keep parsing here.
        let fm = parse_lenient("description: Use when: doing X");
        assert_eq!(fm.description.as_deref(), Some("Use when: doing X"));

        let fm =
            parse_lenient("description: Configure the server: port 8080, mode: strict and: more");
        assert_eq!(
            fm.description.as_deref(),
            Some("Configure the server: port 8080, mode: strict and: more")
        );
    }

    #[test]
    fn escaped_inner_quote_stays_verbatim_after_outer_strip() {
        let fm =
            parse_lenient("description: \"Review since X \\\"review since HEAD\\\" semantics\"");
        assert_eq!(
            fm.description.as_deref(),
            Some("Review since X \\\"review since HEAD\\\" semantics")
        );
    }

    #[test]
    fn lone_quote_character_is_not_stripped() {
        let fm = parse_lenient("description: \"");
        assert_eq!(fm.description.as_deref(), Some("\""));
    }

    // ---- parse_lenient: block scalars -----------------------------------

    #[test]
    fn folded_block_scalar_gt_joins_indented_lines() {
        let yaml = "description: >\n  first line,  \n  second line\nname: x";
        let fm = parse_lenient(yaml);
        assert_eq!(fm.description.as_deref(), Some("first line, second line"));
        assert_eq!(fm.name.as_deref(), Some("x"));
    }

    #[test]
    fn literal_block_scalar_pipe_folds_the_same_way() {
        let yaml = "description: |\n  line one\n  line two\nlicense: MIT";
        let fm = parse_lenient(yaml);
        assert_eq!(fm.description.as_deref(), Some("line one line two"));
        assert_eq!(fm.optional_field("license"), Some("MIT"));
    }

    #[test]
    fn block_scalar_with_chomping_indicator_is_supported() {
        let fm = parse_lenient("description: >-\n  folded\n  chomped");
        assert_eq!(fm.description.as_deref(), Some("folded chomped"));
    }

    #[test]
    fn block_scalar_blank_lines_fold_away_and_dedent_terminates() {
        let yaml = "description: |\n  para one\n\n  para two\nname: after-block";
        let fm = parse_lenient(yaml);
        assert_eq!(fm.description.as_deref(), Some("para one para two"));
        assert_eq!(fm.name.as_deref(), Some("after-block"));
    }

    // ---- parse_lenient: leniency ----------------------------------------

    #[test]
    fn comments_blanks_and_nested_maps_are_skipped() {
        let yaml = "# top comment\n\nmetadata:\n  inner_key: inner_value\n  other: 2\nname: x\ndescription: y\n# trailing comment\n";
        let fm = parse_lenient(yaml);
        assert_eq!(fm.name.as_deref(), Some("x"));
        assert_eq!(fm.description.as_deref(), Some("y"));
        // Nested map content never leaks into the top-level record.
        assert!(fm.raw_pairs.is_empty(), "raw_pairs: {:?}", fm.raw_pairs);
    }

    #[test]
    fn unknown_top_level_scalars_are_recorded_and_capped() {
        let yaml = "license: MIT\ncompatibility: requires pdf tools\nname: x\ndescription: y\nallowed-tools: Read, Grep\n";
        let fm = parse_lenient(yaml);
        assert_eq!(fm.optional_field("license"), Some("MIT"));
        assert_eq!(
            fm.optional_field("compatibility"),
            Some("requires pdf tools")
        );
        assert_eq!(fm.optional_field("allowed-tools"), Some("Read, Grep"));
        assert_eq!(fm.raw_pairs.len(), 3);

        let many = (0..80)
            .map(|i| format!("key{i}: v{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let fm = parse_lenient(&many);
        assert_eq!(fm.raw_pairs.len(), MAX_RAW_PAIRS);
    }

    #[test]
    fn unparsable_lines_are_skipped_not_fatal() {
        let fm = parse_lenient("just some prose\nname: x\n:novalue\n- list item\ndescription: y");
        assert_eq!(fm.name.as_deref(), Some("x"));
        assert_eq!(fm.description.as_deref(), Some("y"));
    }

    #[test]
    fn empty_description_records_as_absent() {
        let fm = parse_lenient("name: x\ndescription: \"\"");
        assert_eq!(fm.name.as_deref(), Some("x"));
        assert_eq!(fm.description, None);
    }

    #[test]
    fn empty_yaml_yields_default() {
        assert_eq!(parse_lenient(""), SkillFrontmatter::default());
        assert_eq!(
            parse_lenient("\n\n# only comments\n"),
            SkillFrontmatter::default()
        );
    }

    // ---- is_valid_skill_name / clamp_description ------------------------

    #[test]
    fn valid_names_pass_the_spec_charset() {
        for ok in ["a", "skill-name", "skill2-name", "a-b-c", &"a".repeat(64)] {
            assert!(is_valid_skill_name(ok), "{ok} should be valid");
        }
    }

    #[test]
    fn invalid_names_fail_the_spec_charset() {
        for bad in [
            "",
            "UPPER",
            "under_score",
            "spa ce",
            "-leading",
            "trailing-",
            "double--hyphen",
            &"a".repeat(65),
        ] {
            assert!(!is_valid_skill_name(bad), "{bad} should be invalid");
        }
    }

    /// #386 — a plugin skill's `namespace::leaf` name is spec-valid.
    #[test]
    fn namespaced_names_pass_the_spec_charset() {
        for ok in [
            "ns::name",
            "stitch::extract-design-md",
            "a::b",
            "ns-2::leaf-2",
            "ds::chart2",
        ] {
            assert!(is_valid_skill_name(ok), "{ok} should be valid");
        }
    }

    /// #386 — exactly ONE `namespace::` prefix, both halves under the bare
    /// charset rules: a second separator, an empty half, an uppercase half and
    /// any other `:` shape stay invalid.
    #[test]
    fn malformed_namespaced_names_fail_the_spec_charset() {
        for bad in [
            "a::b::c",
            "::b",
            "a::",
            "::",
            "ns::::name",
            "NS::name",
            "ns::Name",
            "Ns::name",
            "a:b",
            "ns::leaf_name",
            "ns_::leaf",
            "-ns::leaf",
            "ns::leaf-",
            "ns--x::leaf",
            "ns::le--af",
            "ns::",
        ] {
            assert!(!is_valid_skill_name(bad), "{bad:?} should be invalid");
        }
    }

    /// #386 — the 64-char cap counts the whole name, separator included.
    #[test]
    fn namespaced_name_total_length_is_capped_at_64() {
        let ns = "b".repeat(3);
        let fits = format!("{ns}::{}", "a".repeat(59)); // 3 + 2 + 59 == 64
        assert_eq!(fits.len(), 64);
        assert!(is_valid_skill_name(&fits), "{fits} should be valid");

        let over = format!("{ns}::{}", "a".repeat(60)); // 3 + 2 + 60 == 65
        assert_eq!(over.len(), 65);
        assert!(!is_valid_skill_name(&over), "{over} should be invalid");
    }

    #[test]
    fn clamp_description_truncates_by_chars_not_bytes() {
        let long = "x".repeat(MAX_DESCRIPTION_LEN + 50);
        assert_eq!(
            clamp_description(&long).chars().count(),
            MAX_DESCRIPTION_LEN
        );

        let multibyte: String = "é".repeat(MAX_DESCRIPTION_LEN + 10);
        let clamped = clamp_description(&multibyte);
        assert_eq!(clamped.chars().count(), MAX_DESCRIPTION_LEN);
        assert_eq!(clamped.len(), MAX_DESCRIPTION_LEN * 2); // valid UTF-8 slice

        let trimmed = clamp_description("  padded  ");
        assert_eq!(trimmed, "padded");
    }
}
