use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::api::protocol::CreateMessageRequest;
use crate::engine::query_engine::{CachedRule, QueryLoopConfig, ThinkingConfig};
use crate::engine::query_loop::validate_and_fix_tool_messages;
use crate::models::message::{ContentBlock, Message, MessageContent, SystemSubtype};
use crate::text_util::truncate_utf8_bytes;

/// Load instructions from the user-level `~/.kervan/AGENTS.md` plus the
/// project trio AGENTS.md, .kervan/KERVAN.md, and KERVAN.md.
///
/// Combines all existing non-empty files without shadowing (#508). Each block
/// is labeled with its path, true size and modified date. A per-file
/// cap and a cumulative total budget bound the injected size; candidate order
/// is deterministic: ~/.kervan/AGENTS.md → AGENTS.md → .kervan/KERVAN.md →
/// KERVAN.md, so the last files are the first to be truncated when the budget
/// runs out — the global layer spends first, the project files win conflicts
/// by arriving later (#1092).
pub fn load_project_instructions(cwd: &Path) -> Option<String> {
    load_project_instructions_with_caps(
        cwd,
        crate::config::project_instructions_max_file_bytes(),
        crate::config::project_instructions_max_total_bytes(),
    )
}
/// Read at most `max_bytes + 1` bytes so an oversized file is never fully
/// loaded into RAM. Returns the (possibly truncated) body and the true file
/// size from metadata. UTF-8 boundaries are respected so a multi-byte char at
/// the cap is never sliced in half.
fn read_instruction_file(path: &Path, max_bytes: usize) -> std::io::Result<(String, usize)> {
    use std::io::Read;
    let file_size = std::fs::metadata(path)?.len() as usize;
    let file = std::fs::File::open(path)?;
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1) as u64)
        .read_to_end(&mut buf)?;
    let mut end = buf.len().min(max_bytes);
    while end > 0 && std::str::from_utf8(&buf[..end]).is_err() {
        end -= 1;
    }
    let content = String::from_utf8_lossy(&buf[..end]).into_owned();
    Ok((content, file_size))
}

/// Separator injected between rendered instruction blocks.
const BLOCK_SEPARATOR: &str = "\n\n---\n\n";

/// Body of a truncated block: UTF-8-safe content plus the visible warning
/// marker. The marker is kept whenever it fits; when the remaining budget is
/// too small even for the marker, the content is still emitted so a tiny total
/// cap does not drop the first file entirely.
fn fit_truncated_body(content: String, byte_len: usize, body_budget: usize) -> String {
    let mut body = content;
    truncate_utf8_bytes(&mut body, body_budget);
    loop {
        let warning = format!(
            "\n\n[WARNING: Truncated at {} bytes (total was {} bytes). Edit file to shorten.]",
            body.len(),
            byte_len
        );
        if body.len() + warning.len() <= body_budget {
            body.push_str(&warning);
            return body;
        }
        let overflow = body.len() + warning.len() - body_budget;
        if overflow >= body.len() {
            // Not enough room for the marker even with zero content.
            return body;
        }
        let target = body.len() - overflow;
        truncate_utf8_bytes(&mut body, target);
    }
}

#[cfg(test)]
#[path = "api_builder_truncate_tests.rs"]
mod truncate_tests;

/// Visible stand-in for a file that could not fit even its header. Returns
/// `None` when the marker itself would exceed the remaining budget, so the
/// caller never overshoots (issue #560).
pub(crate) fn omission_marker(label: &str, remaining: usize) -> Option<String> {
    let marker = format!("## {} — omitted: budget\n\n", label);
    (marker.len() <= remaining).then_some(marker)
}

/// Caps-aware loader. Separate from the public entry point so tests can pin
/// small budgets without touching process-wide config state.
pub fn load_project_instructions_with_caps(
    cwd: &Path,
    max_file_bytes: usize,
    max_total_bytes: usize,
) -> Option<String> {
    // `home_opt()` is the state-root DIRECTORY; the global candidate is
    // the `AGENTS.md` file inside it. Passing the directory itself made
    // the loader read a directory and silently skip the global layer.
    let user_agents_md = crate::brand::home_opt().map(|root| root.join("AGENTS.md"));
    load_project_instructions_with_caps_in(
        cwd,
        user_agents_md.as_deref(),
        max_file_bytes,
        max_total_bytes,
    )
}

/// Whether two paths name the same file: lexical equality, or equal
/// canonical forms when both exist (a symlinked cwd or a relative
/// `KERVAN_HOME` must not inline the project file twice).
fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// `_in` seam: the user-level candidate is injected so tests never depend on
/// the real state root (`None` = no global file) (#1092).
pub fn load_project_instructions_with_caps_in(
    cwd: &Path,
    user_agents_md: Option<&Path>,
    max_file_bytes: usize,
    max_total_bytes: usize,
) -> Option<String> {
    // User-level instructions load FIRST (the global layer, #1092): the
    // candidate exists only when the state root resolves — never a
    // cwd-relative fallback onto an empty sentinel (#669). A missing or
    // empty file is skipped silently, like any other candidate.
    let mut candidates: Vec<(&str, PathBuf)> = Vec::new();
    if let Some(path) = user_agents_md {
        // A relocated state root that IS the project cwd (KERVAN_HOME=<project>)
        // would inline the same file twice under two labels, double-spending
        // the shared budget; the project candidate already covers it.
        if !same_file(path, &cwd.join("AGENTS.md")) {
            candidates.push(("~/.kervan/AGENTS.md", path.to_path_buf()));
        }
    }
    candidates.push(("AGENTS.md", cwd.join("AGENTS.md")));
    candidates.push((".kervan/KERVAN.md", cwd.join(".kervan").join("KERVAN.md")));
    candidates.push(("KERVAN.md", cwd.join("KERVAN.md")));

    let mut blocks: Vec<String> = Vec::new();
    let mut breakdown: Vec<String> = Vec::new();
    // Count the FULL rendered block — header + body (+ warning) plus the
    // separator between blocks — never just the body text (issue #560).
    let mut budget_used = 0usize;

    for (label, path) in &candidates {
        let meta = match std::fs::metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[instructions] Failed to read instruction file {}: {}",
                    label,
                    e
                );
                continue;
            }
        };
        let byte_len = meta.len() as usize;
        if byte_len == 0 {
            continue; // truly empty file
        }

        let mtime_str = meta
            .modified()
            .ok()
            .map(|t| {
                let dt: chrono::DateTime<chrono::Utc> = t.into();
                format!(", modified {}", dt.format("%Y-%m-%d"))
            })
            .unwrap_or_default();
        let header = format!("## {} ({} bytes{})\n\n", label, byte_len, mtime_str);

        let sep_len = if blocks.is_empty() {
            0
        } else {
            BLOCK_SEPARATOR.len()
        };
        let remaining = max_total_bytes.saturating_sub(budget_used.saturating_add(sep_len));
        if remaining <= header.len() {
            // No room for even the header. Tell the model the file exists but
            // was dropped, so the omission is visible instead of silent
            // (issue #560).
            crate::log_lifecycle!(
                warn,
                "[instructions] Omitting {} ({} bytes): instruction budget exhausted",
                label,
                byte_len
            );
            if let Some(marker) = omission_marker(label, remaining) {
                budget_used = budget_used
                    .saturating_add(sep_len)
                    .saturating_add(marker.len());
                breakdown.push(format!("{} omitted", label));
                blocks.push(marker);
            }
            continue;
        }
        let body_budget = remaining - header.len();
        let effective_cap = max_file_bytes.min(body_budget);

        let (content, _) = match read_instruction_file(path, effective_cap) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[instructions] Failed to read instruction file {}: {}",
                    label,
                    e
                );
                continue;
            }
        };
        if effective_cap > 0 && content.trim().is_empty() {
            continue; // whitespace-only file
        }

        let body = if byte_len > effective_cap {
            crate::log_lifecycle!(
                info,
                "[instructions] Truncating {} from {} bytes to {} bytes",
                label,
                byte_len,
                content.len()
            );
            fit_truncated_body(content, byte_len, body_budget)
        } else {
            content
        };

        let block = format!("{}{}", header, body);
        budget_used = budget_used
            .saturating_add(sep_len)
            .saturating_add(block.len());
        breakdown.push(format!("{} {}", label, byte_len));
        blocks.push(block);
    }

    // One greppable line per load, on the happy path too (issue #548).
    crate::log_lifecycle!(
        info,
        "project instructions: {} B from {} files ({})",
        budget_used,
        breakdown.len(),
        breakdown.join(", ")
    );

    if blocks.is_empty() {
        None
    } else {
        Some(blocks.join(BLOCK_SEPARATOR))
    }
}

/// A parsed rule file from `.kervan/rules/*.md`.
pub struct RuleFile {
    /// Rule content (with YAML frontmatter stripped).
    content: String,
    /// Optional glob pattern from frontmatter `paths` field.
    paths_pattern: Option<String>,
}

/// Load rules from `.kervan/rules/*.md`, optionally filtering by `recent_file_paths`.
///
/// Rules without a `paths` frontmatter field are loaded unconditionally.
/// Rules with `paths` are only included when at least one entry in
/// `recent_file_paths` matches the glob pattern.
pub fn load_rules_with_paths(cwd: &Path, recent_file_paths: &[String]) -> Vec<String> {
    let rules_dir = cwd.join(".kervan").join("rules");
    let entries = match std::fs::read_dir(&rules_dir) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };

    let mut matched_rules: Vec<String> = Vec::new();

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }

        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let rule = parse_rule_file(&content);
        let should_include = match &rule.paths_pattern {
            None => true,
            Some(pattern) => {
                // Use glob matching: include if any recent file path matches
                match glob::Pattern::new(pattern) {
                    Ok(glob_pattern) => {
                        recent_file_paths.iter().any(|fp| {
                            // Try matching against the full path or just the filename
                            glob_pattern.matches(fp)
                                || glob_pattern.matches(
                                    std::path::Path::new(fp)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(""),
                                )
                        })
                    }
                    Err(e) => {
                        crate::log_lifecycle!(
                            warn,
                            "Warning: invalid glob pattern '{}' in {}: {}",
                            pattern,
                            path.display(),
                            e
                        );
                        // If pattern is invalid, include the rule anyway
                        true
                    }
                }
            }
        };

        if should_include && !rule.content.trim().is_empty() {
            matched_rules.push(format!(
                "# Rule: {}\n\n{}",
                path.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unknown"),
                rule.content
            ));
        }
    }

    matched_rules
}

/// Parse a rule file, extracting YAML frontmatter if present.
///
/// Supports `---` delimited frontmatter with a `paths` field:
/// ```markdown
/// ---
/// paths: "src/**/*.rs"
/// ---
/// Rule content here.
/// ```
pub fn parse_rule_file(content: &str) -> RuleFile {
    let trimmed = content.trim();

    // Check for YAML frontmatter
    if trimmed.starts_with("---") {
        // Find closing ---
        if let Some(rest) = trimmed.get(3..) {
            if let Some(end_idx) = rest.find("---") {
                let frontmatter = &rest[..end_idx];
                let body = rest[end_idx + 3..].trim();

                // Parse paths from frontmatter (simple line-based parsing)
                let paths_pattern = frontmatter.lines().find_map(|line| {
                    let line = line.trim();
                    if line.starts_with("paths:") || line.starts_with("paths :") {
                        let value = line.split_once(':')?.1.trim();
                        // Strip quotes if present
                        let value = value.trim_matches('"').trim_matches('\'');
                        if value.is_empty() {
                            None
                        } else {
                            Some(value.to_string())
                        }
                    } else {
                        None
                    }
                });

                return RuleFile {
                    content: body.to_string(),
                    paths_pattern,
                };
            }
        }
    }

    // No frontmatter
    RuleFile {
        content: trimmed.to_string(),
        paths_pattern: None,
    }
}

/// Load all rule files from `.kervan/rules/*.md` into cached structures.
/// This is called once in `QueryEngine::new()` and the results are reused
/// across turns, avoiding repeated file I/O.
pub fn load_all_rule_files(cwd: &Path) -> Vec<CachedRule> {
    let rules_dir = cwd.join(".kervan").join("rules");
    let entries = match std::fs::read_dir(&rules_dir) {
        Ok(rd) => rd,
        Err(_) => return Vec::new(),
    };

    let mut rules = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }
        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };
        let rule = parse_rule_file(&content);
        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("unknown")
            .to_string();
        rules.push(CachedRule {
            filename,
            content: rule.content,
            paths_pattern: rule.paths_pattern,
        });
    }
    rules
}

/// Filter cached rules against recent file paths using glob matching.
/// Replaces `load_rules_with_paths` for in-memory cached rules.
pub fn filter_cached_rules(cached: &[CachedRule], recent_file_paths: &[String]) -> Vec<String> {
    cached
        .iter()
        .filter(|rule| {
            match &rule.paths_pattern {
                None => true,
                Some(pattern) => {
                    match glob::Pattern::new(pattern) {
                        Ok(glob_pattern) => recent_file_paths.iter().any(|fp| {
                            glob_pattern.matches(fp)
                                || glob_pattern.matches(
                                    std::path::Path::new(fp)
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or(""),
                                )
                        }),
                        Err(_) => true, // Invalid pattern → include anyway
                    }
                }
            }
        })
        .filter(|rule| !rule.content.trim().is_empty())
        .map(|rule| format!("# Rule: {}\n\n{}", rule.filename, rule.content))
        .collect()
}

/// Whether a string looks like a file path: it has a separator or a real
/// extension. Used to pick path mentions out of tool-result text so bare
/// filenames (`main.rs`) activate `paths:`-scoped rules too (issue #560).
fn is_path_like(s: &str) -> bool {
    let s = s.trim();
    if s.is_empty() {
        return false;
    }
    if s.contains('/') || s.contains('\\') {
        return true;
    }
    std::path::Path::new(s)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| !ext.is_empty())
}

/// Extract file paths mentioned in the most recent N messages.
///
/// Looks for file_path, file, path, pattern, cwd, and directory fields in
/// tool inputs and text content.
pub fn extract_recent_file_paths(messages: &[Message], max_messages: usize) -> Vec<String> {
    let start = messages.len().saturating_sub(max_messages);
    let mut paths = Vec::new();

    for msg in &messages[start..] {
        match &msg.content {
            MessageContent::User { message, .. } => {
                // Look for file_path in tool_result content
                if let Value::Array(blocks) = &message.content {
                    for block in blocks {
                        if let Some(content) = block.get("content").and_then(|c| c.as_str()) {
                            // Extract file paths that appear in tool results
                            for line in content.lines().take(50) {
                                if is_path_like(line) {
                                    paths.push(line.trim().to_string());
                                }
                            }
                        }
                    }
                }
                if let Value::String(text) = &message.content {
                    // Simple heuristic: extract path-like strings from text
                    for word in text.split_whitespace() {
                        if (word.contains('/')
                            || word.contains(".rs")
                            || word.contains(".ts")
                            || word.contains(".js")
                            || word.contains(".py")
                            || word.contains(".md")
                            || word.contains(".toml"))
                            && word.len() > 5
                            && word.len() < 300
                        {
                            paths.push(word.to_string());
                        }
                    }
                }
            }
            MessageContent::Assistant { message, .. } => {
                for block in &message.content {
                    if let ContentBlock::ToolUse { input, .. } = block {
                        // Extract file_path from tool inputs
                        if let Some(fp) = input.get("file_path").and_then(|v| v.as_str()) {
                            paths.push(fp.to_string());
                        }
                        if let Some(p) = input.get("path").and_then(|v| v.as_str()) {
                            paths.push(p.to_string());
                        }
                        if let Some(p) = input.get("pattern").and_then(|v| v.as_str()) {
                            paths.push(p.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    // Deduplicate while preserving order
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));

    // Limit to reasonable count
    paths.truncate(50);
    paths
}

/// Build an API request from the current messages and config.
pub fn build_api_request(messages: &[Message], config: &QueryLoopConfig) -> CreateMessageRequest {
    // First validate and fix tool_use/tool_result pairing
    let validated_messages = validate_and_fix_tool_messages(messages);

    // Convert messages to API format
    let mut api_messages: Vec<Value> = validated_messages
        .iter()
        .filter_map(|msg| {
            match &msg.content {
                MessageContent::User { message, .. } => {
                    // Skip empty user messages
                    let is_empty = match &message.content {
                        Value::String(s) => s.trim().is_empty(),
                        Value::Array(arr) => arr.is_empty(),
                        _ => message.content.is_null(),
                    };
                    if is_empty {
                        crate::log_lifecycle!(debug, "Skipping empty user message");
                        return None;
                    }
                    Some(serde_json::json!({
                        "role": message.role,
                        "content": message.content,
                    }))
                }
                MessageContent::Assistant { message, .. } => {
                    // Skip empty assistant messages
                    if message.content.is_empty() {
                        crate::log_lifecycle!(debug, "Skipping empty assistant message");
                        return None;
                    }
                    // Also check if all content blocks are empty
                    let has_content = message.content.iter().any(|block| match block {
                        ContentBlock::Text { text } => !text.trim().is_empty(),
                        // Encrypted-only reasoning (empty text, details
                        // present) is content for same-provider replay;
                        // adapters that cannot use it drop it downstream.
                        ContentBlock::Thinking {
                            thinking,
                            reasoning_details,
                            signature,
                        } => {
                            !thinking.trim().is_empty()
                                || reasoning_details
                                    .as_ref()
                                    .and_then(|d| d.as_array())
                                    .is_some_and(|a| !a.is_empty())
                                // A signed block with omitted display
                                // text is still content: Anthropic
                                // expects the empty thinking block
                                // echoed back with its signature (#1055).
                                || signature.is_some()
                        }
                        ContentBlock::ToolUse { .. } => true,
                        _ => false,
                    });
                    if !has_content {
                        crate::log_lifecycle!(
                            debug,
                            "Skipping assistant message with no valid content"
                        );
                        return None;
                    }
                    let content_value =
                        serde_json::to_value(&message.content).unwrap_or(Value::Array(vec![]));
                    Some(serde_json::json!({
                        "role": message.role,
                        "content": content_value,
                    }))
                }
                // Compact-boundary system messages carry the compaction
                // summary. Render them as a user turn: every adapter drops
                // MessageContent::System otherwise, so the model only ever
                // received the retained tail while the summarisation call was
                // still billed. Role "user" is wire-safe: coalescing below
                // merges any same-role adjacency, and the OpenAI adapter
                // normalises mid-conversation system content into user turns.
                MessageContent::System {
                    subtype: SystemSubtype::CompactBoundary,
                    content,
                } => Some(serde_json::json!({
                    "role": "user",
                    "content": format!(
                        "[Conversation compacted] Summary of the earlier conversation:\n\n{}",
                        content
                    ),
                })),
                _ => None,
            }
        })
        .collect();

    // Inject dynamic <system-reminder> into the last user message to avoid
    // invalidating the cached system prompt prefix.  Git status, session
    // memory, and other per-turn information goes here.  Only genuine user
    // turns receive it: re-appending the reminder to every tool-result
    // continuation turn made the model re-acknowledge the same content
    // (e.g. the session memory summary) after each tool call.
    if let Some(reminder) = build_dynamic_reminder(config, messages.len()) {
        if api_messages.last().is_some_and(is_user_text_turn) {
            if let Some(last_msg) = api_messages.last_mut() {
                // Append the reminder to the existing user message content
                if let Some(content) = last_msg.get_mut("content") {
                    match content {
                        Value::String(s) => {
                            *s = format!("{}\n\n{}", s, reminder);
                        }
                        Value::Array(blocks) => {
                            blocks.push(serde_json::json!({
                                "type": "text",
                                "text": reminder,
                            }));
                        }
                        _ => {
                            // Fallback: replace content with a string containing the reminder
                            *content = Value::String(format!("{}\n\n{}", content, reminder));
                        }
                    }
                }
            }
        }
    }

    // Budget injections and tool-result turns can leave two adjacent `user`
    // messages in the history. Coalesce them (and any other same-role
    // adjacency) so the payload is wire-safe for every adapter.
    coalesce_same_role_messages(&mut api_messages);

    let system = build_system_prompt(config);
    let tools = build_tools_list(config);

    CreateMessageRequest {
        model: config.model.clone(),
        messages: api_messages,
        system,
        tools,
        max_tokens: config.max_tokens,
        stream: true,
        thinking: match &config.thinking_config {
            ThinkingConfig::Disabled => None,
            ThinkingConfig::Adaptive => Some(serde_json::json!({
                "type": "enabled",
                "budget_tokens": 10240
            })),
            ThinkingConfig::Enabled { budget_tokens } => Some(serde_json::json!({
                "type": "enabled",
                "budget_tokens": budget_tokens
            })),
        },
        metadata: None,
        session_id: config.session_id.clone(),
    }
}

/// Merge consecutive same-role wire messages into a single message.
///
/// The history can legitimately contain adjacent `user` messages: the
/// tool-result user turn is pushed before `turn_count` advances, so the
/// iteration/resource-budget grace injections land right after it, and the
/// compact-boundary turn renders as `user` too. Anthropic combines
/// consecutive same-role turns itself, but OpenAI-compatible adapters
/// require strict role alternation and reject the payload outright —
/// coalescing here makes any residual adjacency wire-safe for every
/// adapter. The earlier message is kept (its position and cache prefix are
/// preserved); the later message's content is appended into it.
fn coalesce_same_role_messages(api_messages: &mut Vec<Value>) {
    api_messages.dedup_by(|later, earlier| {
        let role = |m: &Value| {
            m.get("role")
                .and_then(|r| r.as_str())
                .map(std::string::ToString::to_string)
        };
        let (Some(role_a), Some(role_b)) = (role(later), role(earlier)) else {
            return false;
        };
        if role_a != role_b {
            return false;
        }
        let merged = match (earlier.get("content"), later.get("content")) {
            // Two plain-text turns stay plain text (joined with a blank
            // line) so the wire shape of the common case is unchanged.
            (Some(Value::String(a)), Some(Value::String(b))) => {
                Value::String(format!("{a}\n\n{b}"))
            }
            _ => {
                let mut blocks =
                    wire_content_blocks(earlier.get("content").unwrap_or(&Value::Null));
                blocks.extend(wire_content_blocks(
                    later.get("content").unwrap_or(&Value::Null),
                ));
                if role_a == "user" {
                    // tool_result blocks must precede text blocks within a
                    // user message; the stable sort keeps relative order
                    // otherwise.
                    blocks.sort_by_key(|block| {
                        u8::from(block.get("type").and_then(|t| t.as_str()) != Some("tool_result"))
                    });
                }
                Value::Array(blocks)
            }
        };
        if let Some(obj) = earlier.as_object_mut() {
            obj.insert("content".to_string(), merged);
        }
        true
    });
}

/// Normalise one wire message's content into a list of content blocks
/// (plain strings become a single text block).
fn wire_content_blocks(content: &Value) -> Vec<Value> {
    match content {
        Value::Array(blocks) => blocks.clone(),
        Value::String(s) => vec![serde_json::json!({ "type": "text", "text": s })],
        other => vec![other.clone()],
    }
}

/// Build the tools list for one API call over the query's tool snapshot.
///
/// Tool order is part of the cached prefix, so non-deterministic iteration
/// (e.g. HashMap-based) would break caching.
pub fn build_tools_list(config: &QueryLoopConfig) -> Option<Vec<Value>> {
    let expanded = config
        .expanded_tools
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    build_tools_list_with(&config.tools, &expanded)
}

/// Layout, for prompt-cache stability (the tools array is part of the cached
/// prefix): group 1 = non-deferred tools (alphabetical, frozen for the
/// query) carrying the cache breakpoint; group 2 = activated deferred tools
/// (alphabetical — their entries never move the breakpoint); group 3 = stubs
/// (alphabetical). A stub expanding to full schema mutates only its own
/// entry after the breakpoint, so activations never invalidate the prefix.
pub fn build_tools_list_with(
    tools: &[Arc<dyn crate::tools::Tool>],
    expanded: &std::collections::HashSet<String>,
) -> Option<Vec<Value>> {
    if tools.is_empty() {
        return None;
    }
    #[derive(PartialEq, PartialOrd, Ord, Eq)]
    enum Group {
        Frozen,
        Activated,
        Stub,
    }
    let mut entries: Vec<(Group, Value)> = tools
        .iter()
        .map(|t| {
            let is_deferred = t.is_deferred();
            let group = if !is_deferred {
                Group::Frozen
            } else if expanded.contains(t.name()) {
                Group::Activated
            } else {
                Group::Stub
            };
            let entry = if group == Group::Stub {
                // Minimal VALID schema: real gateways reject tools without
                // one, and no wire defer field is sent (deferral is purely
                // this client's serialization choice).
                serde_json::json!({
                    "name": t.name(),
                    "description": t.short_description(),
                    "input_schema": { "type": "object", "properties": {} },
                })
            } else {
                serde_json::json!({
                    "name": t.name(),
                    "description": t.prompt(),
                    "input_schema": t.input_schema(),
                })
            };
            (group, entry)
        })
        .collect();
    entries.sort_by(|a, b| {
        let name_a = a.1.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let name_b = b.1.get("name").and_then(|v| v.as_str()).unwrap_or("");
        a.0.cmp(&b.0).then_with(|| name_a.cmp(name_b))
    });
    // Cache breakpoint after the FROZEN group: activations mutate entries
    // that sit after it, so the cached prefix survives every activation.
    let breakpoint = entries
        .iter()
        .rposition(|(g, _)| *g == Group::Frozen)
        .map(|i| i + 1);
    let mut tool_list: Vec<Value> = entries.into_iter().map(|(_, e)| e).collect();
    if let Some(idx) = breakpoint {
        if let Some(obj) = tool_list.get_mut(idx - 1).and_then(|v| v.as_object_mut()) {
            obj.insert(
                "cache_control".to_string(),
                serde_json::json!({ "type": "ephemeral" }),
            );
        }
    }
    Some(tool_list)
}

/// Build the system prompt from config — **static parts only**.
///
/// Prompt Caching works via prefix matching: any change to the system prompt
/// invalidates the entire cached prefix.  Therefore, only content that is
/// stable across turns is placed here.  Dynamic information (git status,
/// session memory) is injected via `<system-reminder>` user messages instead.
///
/// Order (stable → volatile):
///   1. Core system prompt / custom prompt      ← never changes in-session
///   2. Working directory                        ← never changes in-session
///   3. Project instructions (KERVAN.md)        ← rarely changes
///   4. Project rules (.kervan/rules/)          ← rarely changes
///   5. Append system prompt                     ← rarely changes
pub fn build_system_prompt(config: &QueryLoopConfig) -> Option<Vec<Value>> {
    let mut parts: Vec<String> = Vec::new();

    // 1. Core system prompt
    if let Some(custom) = &config.custom_system_prompt {
        parts.push(custom.clone());
    } else {
        parts.push("You are a helpful AI coding assistant.".to_string());
    }

    // 1b. Execution teaching (always present, custom prompt or not): models
    // otherwise end turns with a promise ("I'll look into it") and no tool
    // call, which the query loop reads as completion — the user must then
    // spend a turn saying "continue" to get the work done. Same-turn
    // execution plus fix-and-retry on tool errors closes that stall path
    // at the prompt level; the loop's one-shot promise nudge is the backstop.
    parts.push(
        "Before ending your turn, check your last paragraph: if it is a plan or a promise, do the work now with a tool call instead of ending the turn. If a tool returned an error, fix its inputs and call it again rather than only describing the error."
            .to_string(),
    );

    // 2. Current working directory (stable within a session)
    parts.push(format!(
        "Current working directory: {}\n\nWhen the user asks to display or show a file's content, output the full content directly in your response. Do not summarize or describe the file — show the actual text.",
        config.cwd.display()
    ));

    // 3. Project instructions from AGENTS.md / KERVAN.md
    if let Some(instructions) = &config.project_instructions {
        parts.push(format!("# Project Instructions\n\n{}", instructions));
    }

    // 4. Project rules from .kervan/rules/*.md (path-filtered from cache)
    {
        let recent_paths = extract_recent_file_paths(&config.recent_messages_for_rules, 10);
        let rules = filter_cached_rules(&config.cached_rules_raw, &recent_paths);
        if !rules.is_empty() {
            parts.push(format!(
                "# Project Rules (from .kervan/rules/)\n\n{}",
                rules.join("\n\n")
            ));
        }
    }

    // 5. Append system prompt
    if let Some(append) = &config.append_system_prompt {
        parts.push(append.clone());
    }

    if parts.is_empty() {
        None
    } else {
        let combined = parts.join("\n\n");
        // Mark the static system prompt with cache_control so the API caches it.
        Some(vec![serde_json::json!({
            "type": "text",
            "text": combined,
            "cache_control": { "type": "ephemeral" },
        })])
    }
}

/// The freshness note appended below the session-memory summary: present
/// when the summary is meaningfully behind the live history, absent when
/// freshness is unknown (`None` — e.g. right after a restore) or recent.
fn summary_freshness_note(age: Option<usize>) -> Option<String> {
    let age = age?;
    if age > crate::engine::session_memory::UPDATE_INTERVAL {
        Some(format!(
            "# Summary Freshness\n\nThe session summary above was last updated {} messages ago; later work may be missing from it.",
            age
        ))
    } else {
        None
    }
}

fn format_file_list(label: &str, files: &[String]) -> String {
    const MAX_FILES: usize = 50;
    if files.len() <= MAX_FILES {
        format!("{label}: {}", files.join(", "))
    } else {
        let shown = files[..MAX_FILES].join(", ");
        let remaining = files.len() - MAX_FILES;
        format!("{label}: {shown} (... and {remaining} more files)")
    }
}

/// Build a `<system-reminder>` user message containing **dynamic** information
/// that changes between turns (git status, session memory, etc.).
///
/// This content is kept out of the system prompt so that the cached prefix
/// remains stable.  The reminder is appended as a user message — the model
/// still sees it, but it doesn't invalidate the prompt cache.
pub fn build_dynamic_reminder(
    config: &QueryLoopConfig,
    live_message_count: usize,
) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();

    // Git status — changes every turn as files are edited
    if let Some(git_info) = &config.git_info {
        let mut git_parts: Vec<String> = Vec::new();
        if let Some(branch) = &git_info.branch {
            git_parts.push(format!("Current git branch: {}", branch));
        }
        if git_info.has_changes {
            let mut change_lines: Vec<String> = Vec::new();
            if !git_info.staged_files.is_empty() {
                change_lines.push(format_file_list("Staged", &git_info.staged_files));
            }
            if !git_info.modified_files.is_empty() {
                change_lines.push(format_file_list("Modified", &git_info.modified_files));
            }
            if !git_info.untracked_files.is_empty() {
                change_lines.push(format_file_list("Untracked", &git_info.untracked_files));
            }
            git_parts.push(format!("Changed files:\n{}", change_lines.join("\n")));
        }
        if !git_parts.is_empty() {
            parts.push(format!("# Git Status\n\n{}", git_parts.join("\n")));
        }
    }

    // Session memory (rolling summary) — updated in the background as the
    // session progresses. A staleness note is appended when the summary is
    // meaningfully behind the current history, so the model can weigh it
    // accordingly instead of treating it as current fact.
    if let Some(sm) = &config.session_memory {
        let memory = sm.get();
        if !memory.is_empty() {
            parts.push(format!("# Session Memory\n\n{}", memory));
            let age = sm.messages_since_update(live_message_count);
            if let Some(note) = summary_freshness_note(age) {
                parts.push(note);
            }
        }
    }

    // Tool health — changes as tools fail across the daemon's queries. Kept
    // in the dynamic reminder (not the cached system prompt) so the cached
    // prefix stays stable while statuses change.
    let health_warnings = config.tool_health.get_warnings();
    if !health_warnings.is_empty() {
        parts.push(format!(
            "# Tool Health Warnings\n\n{}\n\nThese tools have been failing; prefer alternatives \
             or use extra care with their inputs.",
            health_warnings.join("\n")
        ));
    }

    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "<system-reminder>\n{}\n</system-reminder>",
            parts.join("\n\n")
        ))
    }
}

/// Whether the final API message opens a genuine user turn: a user message
/// whose content is plain text, with no tool results attached.  Tool-result
/// continuation turns share the `user` role but must not receive the dynamic
/// reminder again — it was already injected on the turn's first call.
fn is_user_text_turn(msg: &Value) -> bool {
    if msg.get("role").and_then(|r| r.as_str()) != Some("user") {
        return false;
    }
    match msg.get("content") {
        Some(Value::String(_)) => true,
        Some(Value::Array(blocks)) => !blocks
            .iter()
            .any(|b| b.get("type").and_then(|t| t.as_str()) == Some("tool_result")),
        _ => false,
    }
}

#[cfg(test)]
mod reminder_tests;

#[cfg(test)]
mod compact_boundary_tests {
    use super::*;
    use crate::api::protocol::ApiClientConfig;
    use crate::api::unified::UnifiedClient;
    use crate::engine::query_engine::{AdaptiveCompactTracker, MicroCompactConfig};
    use std::path::PathBuf;
    use tokio::sync::watch;

    /// Minimal `QueryLoopConfig` for wire-shaping tests (no network use:
    /// `build_api_request` never touches the client).
    fn make_config() -> QueryLoopConfig {
        let (_abort_tx, abort_rx) = watch::channel(false);
        QueryLoopConfig {
            expanded_tools: Arc::new(std::sync::Mutex::new(std::collections::HashSet::new())),
            api_client: Arc::new(UnifiedClient::new_anthropic(ApiClientConfig {
                api_key: "test".to_string(),
                base_url: None,
                max_retries: None,
                api_path: None,
            })),
            tools: vec![],
            model: "test-model".to_string(),
            max_turns: None,
            cwd: PathBuf::from("/tmp"),
            custom_system_prompt: None,
            append_system_prompt: None,
            project_instructions: None,
            git_info: None,
            thinking_config: ThinkingConfig::Disabled,
            abort_rx,
            session_id: None,
            fallback_models: vec![],
            max_retries_per_model: 2,
            token_counter: Arc::new(tokio::sync::Mutex::new(
                crate::engine::token_counter::TokenCounter::new(200_000, 0.7),
            )),
            parent_turn_id: None,
            agent_label: None,
            team_id: None,
            task_id: None,
            session_memory: None,
            compact_fail_count: 0,
            recent_messages_for_rules: vec![],
            file_cache: None,
            tool_result_store: None,
            initial_budget: None,
            cached_rules_raw: vec![],
            adaptive_compact: AdaptiveCompactTracker::new(),
            tool_health: Arc::new(crate::engine::tool_health::ToolHealthTracker::new()),
            permission: None,
            telemetry: None,
            evolution: None,
            max_budget_usd: None,
            max_tokens_budget: None,
            max_tokens: 16_384,
            micro_compact: MicroCompactConfig::default(),
            context_window: 200_000,
            auto_compact_threshold_ratio: 0.7,
            sessions_dir: None,
            api_timeout_secs: 300,
        }
    }

    fn boundary_message(summary: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::System {
                subtype: SystemSubtype::CompactBoundary,
                content: summary.to_string(),
            },
        }
    }

    fn user_message(text: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::Value::String(text.to_string()),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    /// Regression (issue #409 defect 1): the compaction boundary used to be
    /// dropped by the wire-shaping pipeline, so the model received only the
    /// retained tail while the summarisation call was still billed.
    #[test]
    fn compact_boundary_summary_appears_in_built_api_request() {
        let config = make_config();
        let messages = vec![
            boundary_message("CANARY_SUMMARY_TEXT: key decisions preserved"),
            user_message("continue the work"),
        ];

        let request = build_api_request(&messages, &config);

        assert!(
            request.messages.iter().any(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("user")
                    && m.get("content")
                        .and_then(|c| c.as_str())
                        .unwrap_or_default()
                        .contains("CANARY_SUMMARY_TEXT")
            }),
            "compaction summary must reach the API request as a user turn"
        );
    }

    /// The boundary stays in position (first) so the summary precedes the
    /// retained tail. Both are `user` turns, so they coalesce into one wire
    /// message with the summary text first.
    #[test]
    fn compact_boundary_is_rendered_before_the_retained_tail() {
        let config = make_config();
        let messages = vec![boundary_message("SUMMARY"), user_message("tail message")];

        let request = build_api_request(&messages, &config);

        assert_eq!(request.messages.len(), 1, "same-role turns must coalesce");
        let first = &request.messages[0];
        assert_eq!(first.get("role").and_then(|r| r.as_str()), Some("user"));
        let content = first
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or_default();
        assert!(
            content.contains("SUMMARY"),
            "first wire message must carry the summary"
        );
        assert!(
            content.contains("tail message"),
            "the retained tail must still be present, after the summary"
        );
        assert!(
            content.find("SUMMARY").unwrap() < content.find("tail message").unwrap(),
            "summary must precede the tail"
        );
    }

    /// An assistant turn carrying only encrypted reasoning (empty
    /// readable text, `reasoning_details` present) is content for
    /// same-provider replay and must survive request building; the
    /// adapters drop what they cannot use downstream.
    #[test]
    fn encrypted_only_thinking_turn_survives_request_building() {
        let config = make_config();
        let messages = vec![
            user_message("work on it"),
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::Assistant {
                    message: crate::models::message::ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: vec![ContentBlock::Thinking {
                            thinking: String::new(),
                            reasoning_details: Some(serde_json::json!([
                                {"type": "reasoning.encrypted", "data": "gAAAA"}
                            ])),
                            signature: None,
                        }],
                        stop_reason: Some("end_turn".to_string()),
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            user_message("continue"),
        ];

        let request = build_api_request(&messages, &config);

        assert!(
            request.messages.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_array())
                    .is_some_and(|blocks| {
                        blocks.iter().any(|b| {
                            b.get("reasoning_details")
                                .and_then(|d| d.as_array())
                                .is_some_and(|a| !a.is_empty())
                        })
                    })
            }),
            "encrypted-only thinking turn must reach the wire request: {:?}",
            request.messages
        );
    }

    /// (#1055) Request emission is generic serde over `ContentBlock`:
    /// a captured Anthropic signature must ride the request JSON when
    /// present and leave no field behind when absent.
    #[test]
    fn thinking_signature_rides_request_json_when_present_and_omitted_when_absent() {
        let config = make_config();
        let make = |signature: Option<String>| {
            vec![
                user_message("work on it"),
                Message {
                    uuid: uuid::Uuid::new_v4().to_string(),
                    timestamp: chrono::Utc::now().to_rfc3339(),
                    content: MessageContent::Assistant {
                        message: crate::models::message::ApiAssistantMessage {
                            role: "assistant".to_string(),
                            content: vec![ContentBlock::Thinking {
                                thinking: "plan".to_string(),
                                reasoning_details: None,
                                signature,
                            }],
                            stop_reason: Some("end_turn".to_string()),
                            usage: None,
                        },
                        cost_usd: 0.0,
                        duration_ms: 0,
                    },
                },
                user_message("continue"),
            ]
        };

        let signed = build_api_request(&make(Some("sig-abc".to_string())), &config);
        assert!(
            signed.messages.iter().any(|m| {
                m.get("content")
                    .and_then(|c| c.as_array())
                    .is_some_and(|blocks| {
                        blocks
                            .iter()
                            .any(|b| b.get("signature").and_then(|s| s.as_str()) == Some("sig-abc"))
                    })
            }),
            "signature must reach the wire request: {:?}",
            signed.messages
        );

        let unsigned = build_api_request(&make(None), &config);
        assert!(
            !serde_json::to_string(&unsigned.messages)
                .unwrap()
                .contains("signature"),
            "absent signature must leave no field: {:?}",
            unsigned.messages
        );
    }

    /// (#1139) A signed thinking block with omitted display text
    /// (empty `thinking`, no `reasoning_details`, signature present)
    /// is still content (#1055): Anthropic expects the empty block
    /// echoed back with its signature, so the turn must survive
    /// request building instead of being skipped as no-content.
    #[test]
    fn signature_only_thinking_turn_survives_request_building() {
        let config = make_config();
        let messages = vec![
            user_message("work on it"),
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::Assistant {
                    message: crate::models::message::ApiAssistantMessage {
                        role: "assistant".to_string(),
                        content: vec![ContentBlock::Thinking {
                            thinking: String::new(),
                            reasoning_details: None,
                            signature: Some("sig-omitted-display".to_string()),
                        }],
                        stop_reason: Some("end_turn".to_string()),
                        usage: None,
                    },
                    cost_usd: 0.0,
                    duration_ms: 0,
                },
            },
            user_message("continue"),
        ];

        let request = build_api_request(&messages, &config);

        assert_eq!(
            request.messages.len(),
            3,
            "signed empty thinking turn must not be skipped as no-content: {:?}",
            request.messages
        );
        assert!(
            request.messages.iter().any(|m| {
                m.get("role").and_then(|r| r.as_str()) == Some("assistant")
                    && m.get("content")
                        .and_then(|c| c.as_array())
                        .is_some_and(|blocks| {
                            blocks.iter().any(|b| {
                                b.get("type").and_then(|t| t.as_str()) == Some("thinking")
                                    && b.get("signature").and_then(|s| s.as_str())
                                        == Some("sig-omitted-display")
                            })
                        })
            }),
            "signature-only thinking block must reach the wire request: {:?}",
            request.messages
        );
    }

    /// Other system subtypes (local command output, attachments) are still
    /// local-only and must not reach the wire.
    #[test]
    fn non_boundary_system_messages_are_still_dropped() {
        let config = make_config();
        let messages = vec![
            Message {
                uuid: uuid::Uuid::new_v4().to_string(),
                timestamp: chrono::Utc::now().to_rfc3339(),
                content: MessageContent::System {
                    subtype: SystemSubtype::LocalCommand,
                    content: "local command output".to_string(),
                },
            },
            user_message("hello"),
        ];

        let request = build_api_request(&messages, &config);

        assert_eq!(request.messages.len(), 1);
        assert_eq!(
            request.messages[0].get("content").and_then(|c| c.as_str()),
            Some("hello")
        );
    }

    fn assistant_tool_use_message(tool_use_id: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::Assistant {
                message: crate::models::message::ApiAssistantMessage {
                    role: "assistant".to_string(),
                    content: vec![ContentBlock::ToolUse {
                        id: tool_use_id.to_string(),
                        name: "Bash".to_string(),
                        input: serde_json::json!({"command": "ls"}),
                    }],
                    stop_reason: None,
                    usage: None,
                },
                cost_usd: 0.0,
                duration_ms: 0,
            },
        }
    }

    fn tool_result_user_message(tool_use_id: &str) -> Message {
        Message {
            uuid: uuid::Uuid::new_v4().to_string(),
            timestamp: chrono::Utc::now().to_rfc3339(),
            content: MessageContent::User {
                message: crate::models::message::ApiUserMessage {
                    role: "user".to_string(),
                    content: serde_json::Value::Array(vec![serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": tool_use_id,
                        "content": "ok",
                    })]),
                },
                is_meta: false,
                tool_use_result: None,
            },
        }
    }

    /// Regression (issue #414 defect 2, secondary): a budget grace injection
    /// lands directly after the tool-result user turn, producing two
    /// consecutive `user` roles. OpenAI-compatible adapters reject
    /// non-alternating roles with a 400, so the same-role adjacency must be
    /// coalesced into one user message with the tool_result blocks first.
    #[test]
    fn injected_user_text_coalesces_into_preceding_tool_result_turn() {
        let config = make_config();
        let messages = vec![
            assistant_tool_use_message("tu_1"),
            tool_result_user_message("tu_1"),
            user_message("[System: Iteration budget EXHAUSTED. ...]"),
        ];

        let request = build_api_request(&messages, &config);

        assert_eq!(
            request.messages.len(),
            2,
            "the two adjacent user turns must merge into one"
        );
        assert_eq!(
            request.messages[0].get("role").and_then(|r| r.as_str()),
            Some("assistant")
        );
        let merged = &request.messages[1];
        assert_eq!(merged.get("role").and_then(|r| r.as_str()), Some("user"));
        let blocks = merged
            .get("content")
            .and_then(|c| c.as_array())
            .expect("merged tool-result turn must be a block array");
        assert_eq!(
            blocks[0].get("type").and_then(|t| t.as_str()),
            Some("tool_result")
        );
        assert_eq!(blocks[1].get("type").and_then(|t| t.as_str()), Some("text"));
        assert!(blocks[1]
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .contains("Iteration budget EXHAUSTED"));
    }

    /// Roles must keep alternating: adjacent assistant/user turns are never
    /// merged across roles, and a single message passes through untouched.
    #[test]
    fn alternating_roles_pass_through_unchanged() {
        let config = make_config();
        let messages = vec![
            user_message("run the test"),
            assistant_tool_use_message("tu_1"),
            tool_result_user_message("tu_1"),
        ];

        let request = build_api_request(&messages, &config);

        assert_eq!(request.messages.len(), 3);
        let roles: Vec<&str> = request
            .messages
            .iter()
            .filter_map(|m| m.get("role").and_then(|r| r.as_str()))
            .collect();
        assert_eq!(roles, vec!["user", "assistant", "user"]);
    }

    /// Consecutive plain-text user turns coalesce into a single string
    /// content joined with a blank line (the wire shape of the common case
    /// is unchanged).
    #[test]
    fn consecutive_user_text_turns_join_into_one_string() {
        let config = make_config();
        let messages = vec![user_message("first part"), user_message("second part")];

        let request = build_api_request(&messages, &config);

        assert_eq!(request.messages.len(), 1);
        assert_eq!(
            request.messages[0].get("content").and_then(|c| c.as_str()),
            Some("first part\n\nsecond part")
        );
    }
}

#[cfg(test)]
mod path_like_tests {
    use super::is_path_like;

    // Regression (issue #560): a bare filename with a real extension must be
    // recognized as a path; the old `contains("\\.")` heuristic missed it.
    #[test]
    fn bare_filename_with_extension_is_path_like() {
        assert!(is_path_like("main.rs"));
        assert!(is_path_like("  notes.md  "));
        assert!(is_path_like("src/lib.rs"));
        assert!(is_path_like(".kervan/config.json"));
    }

    #[test]
    fn prose_and_empty_strings_are_not_path_like() {
        assert!(!is_path_like(""));
        assert!(!is_path_like("   "));
        assert!(!is_path_like("all done"));
    }
}
