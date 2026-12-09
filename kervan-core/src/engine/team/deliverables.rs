//! Agent deliverable harvest pipeline.
//!
//! Pure computation over the catalog/memory stacks, consumed by
//! `TeamExecutor`'s mode runners: content extraction from agent output,
//! base-version capture, failure-incident synthesis, and the guarded
//! persist path (security validation, no-clobber, conflict policy,
//! catalog registration, artifact events). Stateless by design — all
//! state arrives as explicit parameters, mirroring `scheduler.rs`.

use std::path::Path;
use std::sync::Arc;

use super::events::TeamEvent;
use super::types::SubAgent;

/// Extract artifact content from the agent's textual response.
/// If target_file has a specific extension (.html, .md, .json, etc.) and the text contains
/// a matching fenced code block, extracts the code. If HTML tags are present, extracts
/// the full HTML document. Otherwise returns the trimmed text.
pub fn extract_artifact_content(text: &str, target_file: &Path) -> String {
    let ext = target_file
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // 1. Try language-specific fenced block with alias matching
    if !ext.is_empty() {
        let candidate_tags: &[&str] = match ext.as_str() {
            "md" | "markdown" => &["markdown", "md"],
            "html" | "htm" => &["html", "htm"],
            "js" | "javascript" => &["javascript", "js"],
            "ts" | "typescript" => &["typescript", "ts"],
            "py" | "python" => &["python", "py"],
            "rs" | "rust" => &["rust", "rs"],
            "sh" | "bash" => &["bash", "sh", "shell"],
            "yml" | "yaml" => &["yaml", "yml"],
            "json" | "jsonl" => &["json", "jsonl"],
            _ => &[ext.as_str()],
        };

        if let Some(content) = extract_fenced_block(trimmed, candidate_tags) {
            return content;
        }
    }

    // 2. Special case for HTML: <!DOCTYPE html> ... </html> or <html> ... </html>
    if ext == "html" || ext == "htm" {
        let lower = trimmed.to_lowercase();
        let start_pos = lower.find("<!doctype html").or_else(|| lower.find("<html"));
        let end_pos = lower.rfind("</html>").map(|p| p + "</html>".len());
        if let (Some(s), Some(e)) = (start_pos, end_pos) {
            if e > s {
                return trimmed[s..e].trim().to_string();
            }
        }
    }

    // 3. Fallback: if entire text is wrapped in generic ```...```, unwrap it
    if trimmed.starts_with("```") && trimmed.ends_with("```") && trimmed.len() >= 6 {
        let inner = &trimmed[3..trimmed.len() - 3];
        let after_first_line = inner
            .split_once('\n')
            .map(|(_, rest)| rest)
            .unwrap_or(inner);
        return after_first_line.trim().to_string();
    }

    trimmed.to_string()
}

/// Helper to extract content from a fenced code block matching candidate language tags.
/// Handles nested code blocks within markdown cleanly by tracking fence depth.
fn extract_fenced_block(text: &str, candidate_tags: &[&str]) -> Option<String> {
    let mut in_block = false;
    let mut min_backticks = 3;
    let mut inner_depth = 0usize;
    let mut collected = Vec::new();

    for line in text.lines() {
        let trimmed_line = line.trim();
        if !in_block {
            let backtick_count = trimmed_line.chars().take_while(|&c| c == '`').count();
            if backtick_count >= 3 {
                let info_str = trimmed_line[backtick_count..].trim();
                let first_word = info_str
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_lowercase();
                if candidate_tags
                    .iter()
                    .any(|&tag| tag.eq_ignore_ascii_case(&first_word))
                {
                    in_block = true;
                    min_backticks = backtick_count;
                    inner_depth = 0;
                    collected.clear();
                }
            }
        } else {
            let backtick_count = trimmed_line.chars().take_while(|&c| c == '`').count();
            if backtick_count >= 3 {
                let rest = trimmed_line[backtick_count..].trim();
                if rest.is_empty() {
                    // Potential closing fence
                    if backtick_count >= min_backticks && inner_depth == 0 {
                        return Some(collected.join("\n").trim().to_string());
                    } else if inner_depth > 0 {
                        inner_depth -= 1;
                        collected.push(line);
                    } else {
                        collected.push(line);
                    }
                } else {
                    // Opening of nested code block (e.g. ```bash inside ```markdown)
                    inner_depth += 1;
                    collected.push(line);
                }
            } else {
                collected.push(line);
            }
        }
    }

    if in_block && !collected.is_empty() {
        Some(collected.join("\n").trim().to_string())
    } else {
        None
    }
}

/// Capture the initial base_version of an agent's deliverable using
/// `resolve_artifact_targets` so capture and write share one stream key (#455).
pub(crate) async fn capture_deliverable_base_version(
    cwd: &Path,
    agent: &mut SubAgent,
    team_id: &str,
    catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
) {
    let output_rel = agent
        .output_file
        .clone()
        .or_else(|| agent.metadata.get("output_file").cloned())
        .or_else(|| agent.metadata.get("artifact_path").cloned());

    let output_rel = match output_rel {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => return,
    };

    if let Some(cat_store) = catalog {
        let targets = resolve_artifact_targets(cwd, agent, &output_rel, &None, team_id, catalog);
        let Some(targets) = targets.await else {
            return;
        };
        let (_, stream_id) = targets.pointer_key;
        if let Ok(ver_opt) = cat_store.event_log().stream_version_async(stream_id).await {
            let ver_str = ver_opt
                .map(|v| v.to_string())
                .unwrap_or_else(|| "0".to_string());
            agent.metadata.insert("base_version".to_string(), ver_str);
        }
    }
}

/// Check if an agent failed against stale dependencies and record an episodic incident.
pub async fn maybe_record_agent_failure_incident(
    agent: &SubAgent,
    error_msg: &str,
    catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
    memory_store: &Option<Arc<crate::engine::memory::MemoryStore>>,
) {
    let mem_store = match memory_store {
        Some(m) => m,
        None => return,
    };

    let cat_store = match catalog {
        Some(c) => c,
        None => return,
    };

    let all_entries = cat_store.list_all().await;
    let mut stale_urns = Vec::new();
    for e in all_entries {
        let is_dirty = e
            .metadata
            .get("is_dirty")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if is_dirty {
            stale_urns.push(e.urn);
        } else if let Some(v) = cat_store.projection().get_cached_verdict(&e.urn).await {
            if matches!(v.kind, crate::engine::catalog::projection::VerdictKind::Red) {
                stale_urns.push(e.urn);
            }
        }
    }
    stale_urns.dedup();

    if !stale_urns.is_empty() {
        let synth = cat_store.incident_synthesizer();
        let role_name = agent
            .metadata
            .get("role")
            .cloned()
            .unwrap_or_else(|| agent.name.clone());
        if let Some(incident) =
            synth.synthesize_task_failure(&agent.id, &role_name, &stale_urns, error_msg)
        {
            if let Err(e) = mem_store.upsert_incident(&incident).await {
                crate::log_lifecycle!(
                    warn,
                    "[deliverables] WARNING: incident upsert failed: {} — incident may be lost",
                    e
                );
            }
        }
    }
}

struct ResolvedArtifactTargets {
    project_slug: String,
    git_branch: Option<String>,
    git_commit: Option<String>,
    git_dirty: bool,
    normalized_versioned: std::path::PathBuf,
    normalized_pointer: std::path::PathBuf,
    /// Canonical stream identity `(pointer_rel, stream_id)` (#455).
    pointer_key: (std::path::PathBuf, String),
}

fn emit_team_error(
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
    agent_id: &str,
    error: String,
) {
    if let Some(ref tx) = event_tx {
        let _ = tx.send(TeamEvent::Error {
            team_id: team_id.to_string(),
            agent_id: Some(agent_id.to_string()),
            error,
        });
    }
}

async fn resolve_artifact_targets(
    cwd: &Path,
    agent: &SubAgent,
    output_rel: &str,
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
    catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
) -> Option<ResolvedArtifactTargets> {
    let project_slug = match catalog {
        Some(cat_store) => match cat_store.project_slug().await {
            Some(stamped) => stamped,
            None => crate::engine::catalog::NamingTemplateEngine::detect_project_slug(cwd).await,
        },
        None => crate::engine::catalog::NamingTemplateEngine::detect_project_slug(cwd).await,
    };
    let (git_branch, git_commit, git_dirty) =
        crate::engine::catalog::NamingTemplateEngine::detect_git_context(cwd).await;

    let naming_engine = crate::engine::catalog::NamingTemplateEngine::new();
    let ext = Path::new(output_rel)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_string();

    let ctx = crate::engine::catalog::naming::TemplateContext {
        project: project_slug.clone(),
        branch: git_branch.clone(),
        commit: git_commit.clone(),
        git_dirty,
        agent: agent.id.clone(),
        team_id: Some(team_id.to_string()),
        ext,
        original_stem: None,
    };

    let (versioned_rel, pointer_rel) = naming_engine.resolve_artifact_paths(output_rel, &ctx);

    let normalized_versioned = match crate::tools::builtins::path_utils::resolve_and_validate_path(
        &versioned_rel.to_string_lossy(),
        cwd,
        &[],
        crate::tools::builtins::path_utils::BoundaryAccess::Write,
    ) {
        Ok(p) => p,
        Err(e) => {
            crate::log_lifecycle!(
                warn,
                "[team] Security: rejected invalid or out-of-cwd artifact target '{:?}' for agent '{}': {}",
                versioned_rel,
                agent.id,
                e
            );
            emit_team_error(
                event_tx,
                team_id,
                &agent.id,
                format!("Security rejected invalid artifact target: {e}"),
            );
            return None;
        }
    };

    // The pointer is a symlink this workspace maintains (<name>.<ext> →
    // <name>.v<n>.<ext>), so it needs the pointer-aware validator. The strict
    // one refuses the link this code created on the previous revision, which
    // silently dropped every second revision of a deliverable.
    let normalized_pointer = match crate::tools::builtins::path_utils::resolve_and_validate_pointer(
        &pointer_rel.to_string_lossy(),
        cwd,
        &[],
    ) {
        Ok(p) => p,
        Err(e) => {
            crate::log_lifecycle!(
                warn,
                "[team] Security: rejected invalid pointer target '{:?}' for agent '{}': {}",
                pointer_rel,
                agent.id,
                e
            );
            emit_team_error(
                event_tx,
                team_id,
                &agent.id,
                format!("Security rejected invalid pointer target: {e}"),
            );
            return None;
        }
    };

    // Canonical stream identity shared by capture and write (#455).
    let pointer_rel_key = normalized_pointer
        .strip_prefix(cwd)
        .unwrap_or(&normalized_pointer)
        .to_path_buf();
    let stream_id =
        crate::engine::catalog::deliverable::deliverable_stream_id(&project_slug, &pointer_rel_key);
    let pointer_key = (pointer_rel_key, stream_id);

    Some(ResolvedArtifactTargets {
        project_slug,
        git_branch,
        git_commit,
        git_dirty,
        normalized_versioned,
        normalized_pointer,
        pointer_key,
    })
}

async fn is_blocked_by_authored_no_clobber(
    cwd: &Path,
    agent: &SubAgent,
    targets: &ResolvedArtifactTargets,
    content: &str,
    agent_written_files: &[String],
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
) -> bool {
    let authored_target = [
        targets.normalized_pointer.as_path(),
        targets.normalized_versioned.as_path(),
    ]
    .into_iter()
    .find(|target| {
        agent_written_files.iter().any(|written| {
            let written_path = Path::new(written);
            let absolute = if written_path.is_absolute() {
                written_path.to_path_buf()
            } else {
                cwd.join(written_path)
            };
            crate::tools::builtins::path_utils::normalize_path(&absolute).as_path() == *target
        })
    });
    if let Some(target) = authored_target {
        let is_different = match tokio::fs::read_to_string(target).await {
            Ok(existing) => existing != content,
            Err(_) => target.exists(), // unreadable/binary existing files must not be clobbered (#515)
        };
        if is_different {
            crate::log_lifecycle!(
                warn,
                "[team] No-clobber: deliverable already authored by agent '{}' at {}; \
                 final message not persisted there",
                agent.id,
                target.display()
            );
            if let Some(ref tx) = event_tx {
                let _ = tx.send(TeamEvent::ArtifactConflict {
                    team_id: team_id.to_string(),
                    agent_id: agent.id.clone(),
                    stream_id: target.display().to_string(),
                    expected_version: None,
                    actual_version: None,
                    path: target.display().to_string(),
                    policy: "no_clobber_agent_authored".to_string(),
                });
            }
            return true;
        }
    }
    false
}

async fn extract_and_upsert_decisions_if_any(
    mem_store_opt: &Option<Arc<crate::engine::memory::MemoryStore>>,
    content_str: &str,
    urn_str: &str,
    versioned_p: &Path,
) {
    if let Some(ref mem_store) = mem_store_opt {
        if crate::engine::memory::DecisionExtractor::is_architectural_path(versioned_p)
            || crate::engine::memory::DecisionExtractor::is_architectural_content(content_str)
        {
            crate::engine::memory::process_and_upsert_deliverable_decisions(
                content_str,
                urn_str,
                Some(versioned_p),
                mem_store,
            )
            .await;
        }
    }
}

/// Deterministic on-disk location for content that lost a version conflict.
/// The `reject` policy removes the versioned file, so the losing content is
/// preserved here (derived from the versioned path plus a content hash) and
/// its path is recorded in `saved_artifact` so it stays retrievable.
fn conflict_sidecar_path(normalized_versioned: &Path, content: &str) -> std::path::PathBuf {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(content.as_bytes());
    let digest: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let short = &digest[..12.min(digest.len())];
    let file_name = normalized_versioned
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("artifact");
    normalized_versioned.with_file_name(format!("{file_name}.conflict-{short}.sidecar"))
}

/// Decide whether a catalog row exists for a freshly recorded deliverable.
/// On a failed registration emit an error event and record the cause in agent
/// metadata, but never stamp `saved_artifact`/`artifact_urn` — the file may be
/// on disk with no index row, so search and projection would disagree.
fn catalog_registration_ok(
    registration: &Result<(), crate::engine::catalog::CatalogError>,
    agent: &mut SubAgent,
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
) -> bool {
    match registration {
        Ok(()) => true,
        Err(e) => {
            crate::log_lifecycle!(warn, "[team] Failed to register artifact in catalog: {}", e);
            emit_team_error(
                event_tx,
                team_id,
                &agent.id,
                format!("Failed to register artifact in catalog: {e}"),
            );
            agent
                .metadata
                .insert("catalog_registration_error".to_string(), e.to_string());
            false
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_saved_artifact(
    agent: &mut SubAgent,
    pointer_display: String,
    versioned_display: String,
    urn: &str,
    version: Option<i64>,
    path_display: String,
    bytes_len: usize,
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
    memory_store: &Option<Arc<crate::engine::memory::MemoryStore>>,
    content: &str,
    decision_urn: &str,
    normalized_versioned: &Path,
) {
    agent
        .metadata
        .insert("saved_artifact".to_string(), pointer_display);
    agent
        .metadata
        .insert("versioned_artifact".to_string(), versioned_display);
    agent
        .metadata
        .insert("artifact_urn".to_string(), urn.to_string());
    if let Some(v) = version {
        agent
            .metadata
            .insert("deliverable_version".to_string(), v.to_string());
    }
    if let Some(ref tx) = event_tx {
        let _ = tx.send(TeamEvent::ArtifactSaved {
            team_id: team_id.to_string(),
            agent_id: agent.id.clone(),
            path: path_display,
            bytes: bytes_len,
        });
    }
    extract_and_upsert_decisions_if_any(memory_store, content, decision_urn, normalized_versioned)
        .await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_artifact_conflict(
    agent: &mut SubAgent,
    normalized_versioned: &Path,
    content: &str,
    stream_id: String,
    expected_version: Option<i64>,
    actual_version: Option<i64>,
    kept_as: Option<std::path::PathBuf>,
    conflict_policy: crate::engine::catalog::ConflictPolicy,
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
) {
    let kept_path_display = kept_as
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    // Under `reject` the versioned file was already removed, so
    // preserve the losing content at a deterministic sidecar path
    // and point saved_artifact at it — otherwise the output exists
    // only inside the agent result and is lost to search/readers.
    let sidecar = conflict_sidecar_path(normalized_versioned, content);
    match crate::fs_atomic::write_atomic_async(sidecar.clone(), content.as_bytes().to_vec()).await {
        Ok(()) => {
            let sidecar_display = sidecar.display().to_string();
            agent
                .metadata
                .insert("saved_artifact".to_string(), sidecar_display.clone());
            agent
                .metadata
                .insert("conflict_sidecar".to_string(), sidecar_display);
        }
        Err(e) => {
            crate::log_lifecycle!(
                warn,
                "[team] Failed to write conflict sidecar to '{}': {}",
                sidecar.display(),
                e
            );
            emit_team_error(
                event_tx,
                team_id,
                &agent.id,
                format!("Failed to preserve conflicted artifact: {e}"),
            );
        }
    }
    if let Some(ref kept) = kept_as {
        agent.metadata.insert(
            "conflicted_artifact".to_string(),
            kept.display().to_string(),
        );
    }
    if let Some(ref tx) = event_tx {
        let _ = tx.send(TeamEvent::ArtifactConflict {
            team_id: team_id.to_string(),
            agent_id: agent.id.clone(),
            stream_id,
            expected_version,
            actual_version,
            path: kept_path_display,
            policy: conflict_policy.to_string(),
        });
    }
}

/// Automatically persist an agent's deliverable to disk if output_file (or metadata) is specified.
#[allow(clippy::too_many_arguments)]
pub async fn maybe_persist_agent_artifact(
    cwd: &Path,
    agent: &mut SubAgent,
    text: &str,
    agent_written_files: &[String],
    event_tx: &Option<tokio::sync::broadcast::Sender<TeamEvent>>,
    team_id: &str,
    catalog: &Option<Arc<crate::engine::catalog::CatalogStore>>,
    default_conflict_policy: crate::engine::catalog::ConflictPolicy,
    memory_store: &Option<Arc<crate::engine::memory::MemoryStore>>,
) {
    let output_rel = match agent
        .output_file
        .clone()
        .or_else(|| agent.metadata.get("output_file").cloned())
        .or_else(|| agent.metadata.get("artifact_path").cloned())
    {
        Some(p) if !p.trim().is_empty() => p.trim().to_string(),
        _ => return,
    };

    let Some(targets) =
        resolve_artifact_targets(cwd, agent, &output_rel, event_tx, team_id, catalog).await
    else {
        return;
    };

    let content = extract_artifact_content(text, &targets.normalized_versioned);
    if content.is_empty() {
        return;
    }

    if is_blocked_by_authored_no_clobber(
        cwd,
        agent,
        &targets,
        &content,
        agent_written_files,
        event_tx,
        team_id,
    )
    .await
    {
        return;
    }

    let base_version: Option<i64> = agent
        .metadata
        .get("base_version")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|v| *v > 0);
    let conflict_policy = agent
        .metadata
        .get("conflict_policy")
        .and_then(|s| s.parse::<crate::engine::catalog::ConflictPolicy>().ok())
        .unwrap_or(default_conflict_policy);

    let path_display = targets.normalized_pointer.display().to_string();
    let versioned_display = targets.normalized_versioned.display().to_string();
    let bytes_len = content.len();
    let resource_id = format!(
        "{}-{}",
        agent.id,
        targets
            .normalized_versioned
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("artifact")
    );
    let urn = crate::engine::catalog::IndexEntry::build_urn(
        crate::engine::catalog::IndexCategory::Artifact,
        &targets.project_slug,
        &resource_id,
    );
    let prel = targets.pointer_key.0.clone();
    let decision_urn = crate::engine::memory::decision_provenance_urn(
        &targets.project_slug,
        &agent.id,
        &prel.display().to_string(),
    );
    let vrel = targets
        .normalized_versioned
        .strip_prefix(cwd)
        .unwrap_or(&targets.normalized_versioned)
        .to_path_buf();

    if let Some(cat_store) = catalog {
        let record_res = crate::engine::catalog::record_deliverable_async(
            cwd.to_path_buf(),
            targets.project_slug.clone(),
            prel.clone(),
            vrel.clone(),
            content.as_bytes().to_vec(),
            base_version,
            conflict_policy,
            cat_store.event_log().clone(),
            Some(urn.clone()),
            Some(team_id.to_string()),
            Some(agent.id.clone()),
        )
        .await;

        match record_res {
            Ok(crate::engine::catalog::DeliverableOutcome::Recorded {
                version,
                versioned_path,
                pointer_path,
                content_hash,
            }) => {
                let entry = crate::engine::catalog::IndexEntry {
                    urn: urn.clone(),
                    category: crate::engine::catalog::IndexCategory::Artifact,
                    name: format!("{} artifact", agent.id),
                    relative_path: vrel,
                    content_hash: content_hash.clone(),
                    size_bytes: bytes_len as u64,
                    created_at: chrono::Utc::now(),
                    updated_at: chrono::Utc::now(),
                    provenance: crate::engine::catalog::Provenance {
                        project_slug: targets.project_slug,
                        git_commit: targets.git_commit,
                        git_branch: targets.git_branch,
                        git_dirty: targets.git_dirty,
                        team_id: Some(team_id.to_string()),
                        agent_id: Some(agent.id.clone()),
                        generator_model: agent.metadata.get("model").cloned(),
                        run_id: None,
                    },
                    metadata: serde_json::json!({
                        "pointer_path": prel.to_string_lossy(),
                        "dependencies": agent.dependencies.clone(),
                        "version": version,
                        "content_sha256": content_hash,
                    }),
                };
                let registration = cat_store.insert(entry).await;
                if catalog_registration_ok(&registration, agent, event_tx, team_id) {
                    finalize_saved_artifact(
                        agent,
                        pointer_path.display().to_string(),
                        versioned_path.display().to_string(),
                        &urn,
                        Some(version),
                        path_display,
                        bytes_len,
                        event_tx,
                        team_id,
                        memory_store,
                        &content,
                        &decision_urn,
                        &targets.normalized_versioned,
                    )
                    .await;
                }
            }
            Ok(crate::engine::catalog::DeliverableOutcome::Unchanged {
                version,
                versioned_path,
                pointer_path,
                ..
            }) => {
                finalize_saved_artifact(
                    agent,
                    pointer_path.display().to_string(),
                    versioned_path.display().to_string(),
                    &urn,
                    Some(version),
                    path_display,
                    bytes_len,
                    event_tx,
                    team_id,
                    memory_store,
                    &content,
                    &decision_urn,
                    &targets.normalized_versioned,
                )
                .await;
            }
            Ok(crate::engine::catalog::DeliverableOutcome::Conflict {
                expected_version,
                actual_version,
                kept_as,
            }) => {
                handle_artifact_conflict(
                    agent,
                    &targets.normalized_versioned,
                    &content,
                    targets.pointer_key.1.clone(),
                    expected_version,
                    actual_version,
                    kept_as,
                    conflict_policy,
                    event_tx,
                    team_id,
                )
                .await;
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] Failed to persist artifact to '{:?}': {}",
                    targets.normalized_versioned,
                    e
                );
                emit_team_error(
                    event_tx,
                    team_id,
                    &agent.id,
                    format!("Failed to persist artifact: {e}"),
                );
            }
        }
    } else {
        let write_res = crate::fs_atomic::write_atomic_async(
            targets.normalized_versioned.clone(),
            content.as_bytes().to_vec(),
        )
        .await;
        match write_res {
            Ok(_) => {
                if targets.normalized_versioned != targets.normalized_pointer {
                    if let Err(e) = crate::fs_atomic::replace_symlink_atomic_async(
                        targets.normalized_versioned.clone(),
                        targets.normalized_pointer.clone(),
                    )
                    .await
                    {
                        crate::log_lifecycle!(
                            warn,
                            "[team] Failed to update artifact pointer '{:?}': {}",
                            targets.normalized_pointer,
                            e
                        );
                    }
                }
                finalize_saved_artifact(
                    agent,
                    path_display.clone(),
                    versioned_display,
                    &urn,
                    None,
                    path_display,
                    bytes_len,
                    event_tx,
                    team_id,
                    memory_store,
                    &content,
                    &decision_urn,
                    &targets.normalized_versioned,
                )
                .await;
            }
            Err(e) => {
                crate::log_lifecycle!(
                    warn,
                    "[team] Failed to write artifact to '{:?}': {}",
                    targets.normalized_versioned,
                    e
                );
                emit_team_error(
                    event_tx,
                    team_id,
                    &agent.id,
                    format!("Failed to write artifact: {e}"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn test_extract_artifact_content_fenced_code_block() {
        let text = "Here is the resulting HTML:\n```html\n<!DOCTYPE html><html><body>Audit</body></html>\n```\nDone!";
        let target = Path::new("report.html");
        let content = extract_artifact_content(text, target);
        assert_eq!(content, "<!DOCTYPE html><html><body>Audit</body></html>");
    }

    #[test]
    fn test_extract_artifact_content_html_tag_fallback() {
        let text = "The final document:\n<!DOCTYPE html>\n<html><head><title>Test</title></head><body>OK</body></html>\nEnjoy!";
        let target = Path::new("report.html");
        let content = extract_artifact_content(text, target);
        assert_eq!(
            content,
            "<!DOCTYPE html>\n<html><head><title>Test</title></head><body>OK</body></html>"
        );
    }

    #[test]
    fn test_extract_artifact_content_plain_markdown() {
        let text = "# Audit Summary\n\nAll clear.";
        let target = Path::new("report.md");
        let content = extract_artifact_content(text, target);
        assert_eq!(content, "# Audit Summary\n\nAll clear.");
    }

    #[test]
    fn test_extract_artifact_content_markdown_alias_and_nested_code() {
        let text = "Here is the deliverable report:\n```markdown\n# Audit Report\n\n```bash\ncargo test\n```\n\nAll tests passed.\n```\nHope that helps!";
        let target = Path::new("report.md");
        let content = extract_artifact_content(text, target);
        assert_eq!(
            content,
            "# Audit Report\n\n```bash\ncargo test\n```\n\nAll tests passed."
        );
    }

    #[test]
    fn test_extract_artifact_content_code_alias() {
        let text = "Implementation:\n```rust\npub fn calculate() -> u64 {\n    42\n}\n```\nDone.";
        let target = Path::new("src/calc.rs");
        let content = extract_artifact_content(text, target);
        assert_eq!(content, "pub fn calculate() -> u64 {\n    42\n}");
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_hermetic() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let mut agent = SubAgent::new("doc-agent", "Generate report")
            .with_output_file("docs/history/test_report.html");

        let text = "Output:\n```html\n<h1>Report Title</h1>\n```";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let expected_file = cwd.join("docs/history/test_report.html");
        assert!(expected_file.exists());
        let saved_text = tokio::fs::read_to_string(&expected_file).await.unwrap();
        assert_eq!(saved_text, "<h1>Report Title</h1>");
        // Compare as Paths: the saved metadata carries the platform-native
        // separator (`\` on Windows), the literal above uses `/`.
        assert_eq!(
            agent
                .metadata
                .get("saved_artifact")
                .map(std::path::PathBuf::from),
            Some(expected_file.clone())
        );

        let event = rx.try_recv().unwrap();
        match event {
            TeamEvent::ArtifactSaved {
                team_id,
                agent_id,
                path,
                bytes,
            } => {
                assert_eq!(team_id, "team-test");
                assert_eq!(agent_id, "doc-agent");
                assert_eq!(std::path::PathBuf::from(path), expected_file);
                assert_eq!(bytes, "<h1>Report Title</h1>".len());
            }
            _ => panic!("Expected ArtifactSaved event, got {:?}", event),
        }
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_registers_in_catalog() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();
        let catalog = Arc::new(crate::engine::catalog::CatalogStore::new_in_memory());

        let mut agent = SubAgent::new("doc-agent", "Generate report")
            .with_output_file("docs/history/test_report.html");

        let text = "Output:\n```html\n<h1>Catalog Title</h1>\n```";
        let (tx, _rx) = tokio::sync::broadcast::channel(10);

        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-catalog-test",
            &Some(Arc::clone(&catalog)),
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let urn = agent.metadata.get("artifact_urn").unwrap();
        let entry = catalog.get(urn).await.unwrap();
        assert_eq!(
            entry.category,
            crate::engine::catalog::IndexCategory::Artifact
        );
        assert_eq!(
            entry.provenance.team_id,
            Some("team-catalog-test".to_string())
        );
        assert_eq!(entry.provenance.agent_id, Some("doc-agent".to_string()));
        assert_eq!(entry.size_bytes, "<h1>Catalog Title</h1>".len() as u64);
    }

    #[tokio::test]
    async fn test_maybe_persist_never_clobbers_agent_authored_deliverable() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let rel = "docs/history/agent_report.md";
        let target = cwd.join(rel);
        tokio::fs::create_dir_all(target.parent().unwrap())
            .await
            .unwrap();
        let authored = "# Real deliverable\n\n18 KB of agent-authored findings.";
        tokio::fs::write(&target, authored).await.unwrap();

        let mut agent = SubAgent::new("synthesis-agent", "Write the audit").with_output_file(rel);

        let final_message =
            "Compacted summary:\n```markdown\nReport written to docs/history/agent_report.md\n```";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            final_message,
            &[rel.to_string()],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let preserved = tokio::fs::read_to_string(&target).await.unwrap();
        assert_eq!(
            preserved, authored,
            "agent-authored deliverable must never be clobbered by the harvest"
        );
        assert!(
            !agent.metadata.contains_key("saved_artifact"),
            "skipped harvest must not record artifact metadata"
        );
        let event = rx
            .try_recv()
            .expect("ArtifactConflict warning event expected");
        match event {
            TeamEvent::ArtifactConflict { policy, path, .. } => {
                assert_eq!(policy, "no_clobber_agent_authored");
                assert!(path.ends_with("agent_report.md"));
            }
            _ => panic!("Expected ArtifactConflict event, got {:?}", event),
        }
    }

    #[tokio::test]
    async fn test_maybe_persist_never_clobbers_binary_authored_deliverable() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let rel = "docs/history/binary_blob.bin";
        let target = cwd.join(rel);
        tokio::fs::create_dir_all(target.parent().unwrap())
            .await
            .unwrap();
        // Non-UTF-8 bytes: read_to_string fails, so the no-clobber guard must
        // fall back to target.exists() and refuse to overwrite (#515).
        let binary = vec![0x00u8, 0xFF, 0xFE, 0x80, 0x41, 0x00];
        tokio::fs::write(&target, &binary).await.unwrap();

        let mut agent = SubAgent::new("synthesis-agent", "Write the audit").with_output_file(rel);
        let final_message = "harvested placeholder text";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            final_message,
            &[rel.to_string()],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let preserved = tokio::fs::read(&target).await.unwrap();
        assert_eq!(
            preserved, binary,
            "non-UTF-8 binary deliverable must not be clobbered by the harvest"
        );
        assert!(
            !agent.metadata.contains_key("saved_artifact"),
            "skipped harvest must not record artifact metadata"
        );
        let event = rx
            .try_recv()
            .expect("ArtifactConflict warning event expected");
        match event {
            TeamEvent::ArtifactConflict { policy, path, .. } => {
                assert_eq!(policy, "no_clobber_agent_authored");
                assert!(path.ends_with("binary_blob.bin"));
            }
            _ => panic!("Expected ArtifactConflict event, got {:?}", event),
        }
    }

    #[tokio::test]
    async fn test_maybe_persist_agent_artifact_rejects_path_traversal() {
        let temp_dir = tempfile::tempdir().unwrap();
        let cwd = temp_dir.path();

        let mut agent =
            SubAgent::new("evil-agent", "Escape cwd").with_output_file("../../escape.txt");

        let text = "malicious payload";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);

        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-test",
            &None,
            crate::engine::catalog::ConflictPolicy::KeepBoth,
            &None,
        )
        .await;

        let escaped_file = cwd.parent().unwrap().join("escape.txt");
        assert!(!escaped_file.exists());
        assert!(!agent.metadata.contains_key("saved_artifact"));
        let ev = rx
            .try_recv()
            .expect("TeamEvent::Error should be emitted on security rejection");
        assert!(matches!(ev, TeamEvent::Error { .. }));
    }

    /// #455: normalisation and absolute/relative variants resolve to one stream key.
    #[tokio::test]
    async fn capture_and_write_stream_keys_agree_across_normalisation_variants() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path().to_path_buf();
        let agent = SubAgent::new("agent-a", "");
        let abs = cwd.join("docs/x.md").to_string_lossy().to_string();
        let variants = ["docs/x.md", "./docs/x.md", "a/../docs/x.md", abs.as_str()];
        let first = resolve_artifact_targets(&cwd, &agent, variants[0], &None, "team-1", &None)
            .await
            .expect("valid target")
            .pointer_key;
        for variant in &variants[1..] {
            let key = resolve_artifact_targets(&cwd, &agent, variant, &None, "team-1", &None)
                .await
                .expect("valid target")
                .pointer_key;
            assert_eq!(key, first, "variant {variant} must agree");
        }
    }

    #[test]
    fn conflict_sidecar_path_is_deterministic_and_in_same_dir() {
        let versioned = Path::new("/tmp/cwd/docs/report.v2.md");
        let a = conflict_sidecar_path(versioned, "conflicting content");
        let b = conflict_sidecar_path(versioned, "conflicting content");
        let c = conflict_sidecar_path(versioned, "different content");
        assert_eq!(a, b, "same content must map to the same sidecar path");
        assert_ne!(a, c, "different content must not share a sidecar path");
        assert_eq!(a.parent(), versioned.parent());
        assert!(a.to_string_lossy().ends_with(".sidecar"));
        assert!(a.to_string_lossy().contains(".conflict-"));
    }

    #[tokio::test]
    async fn conflict_outcome_writes_retrievable_sidecar() {
        let temp = tempfile::tempdir().unwrap();
        let cwd = temp.path();
        let catalog = Arc::new(crate::engine::catalog::CatalogStore::new_in_memory());

        let mut agent = SubAgent::new("writer", "Task").with_output_file("docs/report.md");
        // A stale base version forces the optimistic-concurrency precondition
        // to fail; `reject` then removes the versioned file entirely.
        agent
            .metadata
            .insert("base_version".to_string(), "1".to_string());

        let text = "Output:\n```markdown\n# Conflicting report\n\nFresh findings.\n```";
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);
        maybe_persist_agent_artifact(
            cwd,
            &mut agent,
            text,
            &[],
            &Some(tx),
            "team-conflict",
            &Some(catalog),
            crate::engine::catalog::ConflictPolicy::Reject,
            &None,
        )
        .await;

        let saved = agent
            .metadata
            .get("saved_artifact")
            .expect("conflict must record a retrievable path");
        let sidecar = std::path::PathBuf::from(saved);
        assert!(
            sidecar.exists(),
            "sidecar must exist: {}",
            sidecar.display()
        );
        let content = tokio::fs::read_to_string(&sidecar).await.unwrap();
        assert_eq!(content, "# Conflicting report\n\nFresh findings.");
        assert!(saved.ends_with(".sidecar"));

        let event = rx.try_recv().expect("ArtifactConflict event expected");
        assert!(matches!(event, TeamEvent::ArtifactConflict { .. }));
    }

    #[tokio::test]
    async fn failed_catalog_registration_is_not_stamped_as_saved() {
        let mut agent = SubAgent::new("writer", "Task");
        let (tx, mut rx) = tokio::sync::broadcast::channel(10);
        let registration: Result<(), crate::engine::catalog::CatalogError> = Err(
            crate::engine::catalog::CatalogError::Storage("insert failed".to_string()),
        );

        let ok = catalog_registration_ok(&registration, &mut agent, &Some(tx), "team-1");
        assert!(!ok);
        assert!(!agent.metadata.contains_key("saved_artifact"));
        assert!(!agent.metadata.contains_key("artifact_urn"));
        assert_eq!(
            agent
                .metadata
                .get("catalog_registration_error")
                .map(String::as_str),
            Some("Storage error: insert failed")
        );
        match rx.try_recv().expect("Error event expected") {
            TeamEvent::Error { error, .. } => assert!(error.contains("insert failed")),
            other => panic!("Expected Error event, got {other:?}"),
        }

        // A successful registration is reported as such without recording a
        // failure in metadata.
        let mut ok_agent = SubAgent::new("writer-2", "Task");
        let (tx_ok, _) = tokio::sync::broadcast::channel(10);
        assert!(catalog_registration_ok(
            &Ok(()),
            &mut ok_agent,
            &Some(tx_ok),
            "team-1"
        ));
        assert!(!ok_agent.metadata.contains_key("catalog_registration_error"));
    }
}
