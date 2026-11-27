//! Evolve tool — allows the agent to create, improve, and manage skills autonomously.
//!
//! Operations:
//! - create_skill: Write a new skill from observed patterns
//! - improve_skill: Refine an existing skill based on usage feedback
//! - list_candidates: Show auto-extracted skill candidates
//! - promote: Promote a candidate to a real skill
//! - export_training: Export trajectory data for RLHF fine-tuning

use async_trait::async_trait;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::engine::evolution::{is_safe_skill_name, EvolutionEngine};
use crate::tools::trait_def::*;

pub struct EvolveTool {
    evolution: Arc<EvolutionEngine>,
}

impl EvolveTool {
    pub fn new(evolution: Arc<EvolutionEngine>) -> Self {
        Self { evolution }
    }
}

/// Extract `skill_name` from the input, rejecting names that could escape
/// the skills directory when joined into a path.
fn validated_skill_name(input: &Value) -> Result<&str, ToolError> {
    let name = input
        .get("skill_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| ToolError::ExecutionFailed("Missing 'skill_name'".to_string()))?;
    if !is_safe_skill_name(name) {
        return Err(ToolError::ExecutionFailed(
            "Invalid 'skill_name': use only letters, numbers, '-' or '_' (max 80 chars)"
                .to_string(),
        ));
    }
    Ok(name)
}

#[async_trait]
impl Tool for EvolveTool {
    fn name(&self) -> &str {
        "Evolve"
    }

    fn aliases(&self) -> Vec<&str> {
        vec!["evolve", "self_improve"]
    }

    fn input_schema(&self) -> JsonSchema {
        JsonSchema {
            schema_type: "object".to_string(),
            properties: Some(json!({
                "operation": {
                    "type": "string",
                    "enum": ["create_skill", "improve_skill", "list_candidates", "promote", "export_training", "run_improvement_cycle"],
                    "description": "The evolution operation to perform"
                },
                "skill_name": {
                    "type": "string",
                    "description": "Name of the skill (for create/improve/promote)"
                },
                "content": {
                    "type": "string",
                    "description": "Markdown content of the skill (for create/improve)"
                },
                "reason": {
                    "type": "string",
                    "description": "Why this skill is being created or how it's being improved"
                },
                "scope": {
                    "type": "string",
                    "enum": ["personal", "project"],
                    "description": "Where to save the skill: 'personal' (default, ~/.kervan/skills/, cross-project) or 'project' (<cwd>/.kervan/skills/, project-specific)"
                }
            })),
            required: Some(vec!["operation".to_string()]),
            description: Some("Create, improve, and manage skills for self-evolution".to_string()),
        }
    }

    fn prompt(&self) -> String {
        r#"Self-evolution tool. Use this to make yourself better over time:

- create_skill: When you notice a repeating pattern in user requests, create a reusable skill.
  Skills are markdown files that describe a procedure. Include: trigger conditions, step-by-step
  instructions, examples, and edge cases. Good skills save the user from repeating instructions.

- improve_skill: When a skill works but could be better, update it with lessons learned.
  Include what changed and why.

- list_candidates: Show auto-extracted skill candidates from recent successful interactions.

- promote: Promote a candidate to a real skill (provide refined content).

- export_training: Export interaction trajectories as RLHF training data for model fine-tuning.

Guidelines for skill creation:
1. Only create skills for patterns you've seen at least 2-3 times
2. Skills should be specific enough to be useful, general enough to be reusable
3. Include the user's preferences and style in the skill
4. Update skills when you learn something new about the user's workflow"#
            .to_string()
    }

    fn is_read_only(&self, input: &Value) -> bool {
        let op = input
            .get("operation")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        matches!(op, "list_candidates")
    }

    fn is_concurrency_safe(&self, input: &Value) -> bool {
        self.is_read_only(input)
    }

    async fn call(
        &self,
        input: Value,
        context: &ToolContext,
        _progress: &dyn ProgressSender,
    ) -> Result<ToolResult, ToolError> {
        let operation = input
            .get("operation")
            .and_then(|v| v.as_str())
            .ok_or_else(|| ToolError::ExecutionFailed("Missing 'operation'".to_string()))?;

        match operation {
            "create_skill" => {
                let name = validated_skill_name(&input)?;
                let content = input
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ToolError::ExecutionFailed("Missing 'content'".to_string()))?;
                let reason = input
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Auto-created by evolution engine");

                let skills_dir = skill_target_dir(&input, &context.cwd)?;
                let _ = tokio::fs::create_dir_all(&skills_dir).await;
                let skill_path = skills_dir.join(format!("{}.md", name));

                // Add metadata header
                let full_content = format!(
                    "---\ndescription: {}\ncreated_by: evolution\ncreated_at: {}\nversion: 1\n---\n\n{}",
                    reason,
                    chrono::Utc::now().to_rfc3339(),
                    content
                );

                tokio::fs::write(&skill_path, &full_content)
                    .await
                    .map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to write skill: {}", e))
                    })?;

                Ok(ToolResult {
                    data: json!({
                        "created": true,
                        "path": skill_path.display().to_string(),
                        "name": name,
                    }),
                    is_error: false,
                })
            }

            "improve_skill" => {
                let name = validated_skill_name(&input)?;
                let content = input
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ToolError::ExecutionFailed("Missing 'content'".to_string()))?;
                let reason = input
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Improved based on usage");

                let skills_dir = skill_target_dir(&input, &context.cwd)?;
                let skill_path = skills_dir.join(format!("{}.md", name));

                // Read existing to get version (async: `call` is on the runtime).
                let version = if let Ok(existing) = tokio::fs::read_to_string(&skill_path).await {
                    existing
                        .lines()
                        .find(|l| l.starts_with("version:"))
                        .and_then(|l| l.split(':').nth(1))
                        .and_then(|v| v.trim().parse::<u32>().ok())
                        .unwrap_or(0)
                        + 1
                } else {
                    1
                };

                let full_content = format!(
                    "---\ndescription: {}\nupdated_by: evolution\nupdated_at: {}\nversion: {}\n---\n\n{}",
                    reason,
                    chrono::Utc::now().to_rfc3339(),
                    version,
                    content
                );

                tokio::fs::write(&skill_path, &full_content)
                    .await
                    .map_err(|e| {
                        ToolError::ExecutionFailed(format!("Failed to write skill: {}", e))
                    })?;

                Ok(ToolResult {
                    data: json!({
                        "improved": true,
                        "path": skill_path.display().to_string(),
                        "version": version,
                    }),
                    is_error: false,
                })
            }

            "list_candidates" => {
                let candidates = self.evolution.list_candidates().await;
                Ok(ToolResult {
                    data: json!({
                        "candidates": candidates,
                        "count": candidates.len(),
                    }),
                    is_error: false,
                })
            }

            "promote" => {
                let name = input
                    .get("skill_name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ToolError::ExecutionFailed("Missing 'skill_name'".to_string())
                    })?;
                let content = input
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| ToolError::ExecutionFailed("Missing 'content'".to_string()))?;

                match self
                    .evolution
                    .promote_skill(&context.cwd, name, content)
                    .await
                {
                    Ok(path) => Ok(ToolResult {
                        data: json!({"promoted": true, "path": path}),
                        is_error: false,
                    }),
                    Err(e) => Ok(ToolResult {
                        data: json!({"error": e}),
                        is_error: true,
                    }),
                }
            }

            "export_training" => {
                let (data, summary) = self.evolution.export_training_data_with_summary().await;
                let count = data.len();
                if summary.rated == 0 {
                    eprintln!(
                        "[evolution] WARNING: training export has 0 rated trajectories \
                         ({} rows, all neutral) — there is no preference signal to learn from. \
                         Use /rate to rate recent runs.",
                        summary.total
                    );
                }

                // Also write to a file atomically for easy access
                let dir = context.cwd.join(".kervan").join(EVOLUTION_DIR);
                let _ = tokio::fs::create_dir_all(&dir).await;
                let export_path = dir.join("training_export.jsonl");
                let mut buf = Vec::new();
                use std::io::Write;
                for item in &data {
                    if let Ok(line) = serde_json::to_string(item) {
                        let _ = writeln!(buf, "{}", line);
                    }
                }
                let tmp_path = dir.join(format!(".training_export.{}.tmp", uuid::Uuid::new_v4()));
                if let Err(e) = tokio::fs::write(&tmp_path, &buf).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(ToolError::ExecutionFailed(format!(
                        "Failed to write training export: {}",
                        e
                    )));
                }
                if let Err(e) = tokio::fs::rename(&tmp_path, &export_path).await {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(ToolError::ExecutionFailed(format!(
                        "Failed to finalize training export: {}",
                        e
                    )));
                }

                Ok(ToolResult {
                    data: json!({
                        "exported": count,
                        "path": export_path.display().to_string(),
                        "format": "jsonl",
                        "shape": "flat_labelled_rows",
                        "fields": ["prompt", "response", "rating", "pair_id", "tool_count", "duration_ms"],
                        "summary": summary,
                    }),
                    is_error: false,
                })
            }

            "run_improvement_cycle" => {
                let report = self.evolution.run_improvement_cycle().await;
                Ok(ToolResult {
                    data: json!({
                        "skills_evaluated": report.skills_evaluated,
                        "skills_improved": report.skills_improved,
                        "skills_retired": report.skills_retired,
                        "actions": report.actions,
                    }),
                    is_error: false,
                })
            }

            other => Err(ToolError::ExecutionFailed(format!(
                "Unknown operation: {}",
                other
            ))),
        }
    }
}

const EVOLUTION_DIR: &str = "evolution";

/// Skill directory for a create/improve call: `<cwd>/.kervan/skills` for the
/// project scope, else the operator's personal skills root. A tool that WRITES
/// skill files must refuse when no home resolves, instead of seeding
/// `/tmp/.kervan` or a cwd-relative `./.kervan` (#669).
fn skill_target_dir(input: &Value, cwd: &Path) -> Result<PathBuf, ToolError> {
    if input.get("scope").and_then(|v| v.as_str()) == Some("project") {
        return Ok(cwd.join(".kervan").join("skills"));
    }
    crate::brand::home_opt()
        .map(|home| home.join("skills"))
        .ok_or_else(|| {
            ToolError::ExecutionFailed(
                "No state root for a personal skill: neither KERVAN_HOME nor HOME/USERPROFILE is \
                 set. Pass scope \"project\" to write under <cwd>/.kervan/skills, or set KERVAN_HOME."
                    .to_string(),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::evolution::EvolutionEngine;
    use crate::engine::query_engine::NoopProgressSender;
    use tempfile::tempdir;

    #[test]
    fn evolve_tool_read_only_only_for_list_candidates() {
        let tmp = tempdir().unwrap();
        let engine = Arc::new(EvolutionEngine::new(tmp.path()));
        let tool = EvolveTool::new(engine);

        let list = json!({ "operation": "list_candidates" });
        assert!(tool.is_read_only(&list));
        assert!(tool.is_concurrency_safe(&list));

        for op in [
            "export_training",
            "create_skill",
            "improve_skill",
            "promote",
            "run_improvement_cycle",
        ] {
            let input = json!({ "operation": op });
            assert!(
                !tool.is_read_only(&input),
                "operation '{op}' must not be read-only"
            );
            assert!(
                !tool.is_concurrency_safe(&input),
                "operation '{op}' must not be concurrency-safe"
            );
        }
    }

    #[tokio::test]
    async fn export_training_writes_atomically_without_leaving_temp_files() {
        let tmp = tempdir().unwrap();
        let engine = Arc::new(EvolutionEngine::new(tmp.path()));
        let tool = EvolveTool::new(engine);
        let ctx = ToolContext {
            cwd: tmp.path().to_path_buf(),
            ..ToolContext::default()
        };

        let res = tool
            .call(
                json!({ "operation": "export_training" }),
                &ctx,
                &NoopProgressSender,
            )
            .await
            .unwrap();
        assert!(!res.is_error);

        let evo_dir = tmp.path().join(".kervan").join(EVOLUTION_DIR);
        assert!(evo_dir.join("training_export.jsonl").exists());

        let leftovers: Vec<_> = std::fs::read_dir(&evo_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files must not remain after export"
        );
    }
}
