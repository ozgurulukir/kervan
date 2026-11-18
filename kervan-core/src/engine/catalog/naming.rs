use chrono::Utc;
use std::path::{Path, PathBuf};

/// Template engine for project-scoped, collision-free deliverable naming.
#[derive(Debug, Clone)]
pub struct NamingTemplateEngine {
    default_pattern: String,
}

impl Default for NamingTemplateEngine {
    fn default() -> Self {
        Self {
            default_pattern: "artifacts/{project}_{branch}_{short_sha}_{timestamp}_{agent}.{ext}"
                .to_string(),
        }
    }
}

/// Context used to evaluate dynamic naming templates.
#[derive(Debug, Clone, Default)]
pub struct TemplateContext {
    pub project: String,
    pub branch: Option<String>,
    pub commit: Option<String>,
    pub git_dirty: bool,
    pub agent: String,
    pub team_id: Option<String>,
    pub ext: String,
    pub original_stem: Option<String>,
}

/// Retention rules for historical deliverables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRetention {
    pub keep_last: usize,
    pub max_age_days: Option<u32>,
}

impl Default for ArtifactRetention {
    fn default() -> Self {
        Self {
            keep_last: 10,
            max_age_days: Some(30),
        }
    }
}

impl NamingTemplateEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_pattern(pattern: impl Into<String>) -> Self {
        Self {
            default_pattern: pattern.into(),
        }
    }

    pub fn default_pattern(&self) -> &str {
        &self.default_pattern
    }

    /// Resolve an output file path.
    /// If `declared_path` contains `{...}` template variables, substitutes them.
    /// Otherwise, generates a versioned target path and returns (versioned_path, pointer_path).
    pub fn resolve_artifact_paths(
        &self,
        declared_path: &str,
        ctx: &TemplateContext,
    ) -> (PathBuf, PathBuf) {
        let declared = declared_path.trim();

        if declared.is_empty() {
            let rendered = self.render_template(&self.default_pattern, ctx);
            let p = PathBuf::from(&rendered);
            return (p.clone(), p);
        }

        // 1. If declared_path explicitly has template variables:
        if declared.contains('{') && declared.contains('}') {
            let rendered = self.render_template(declared, ctx);
            let p = PathBuf::from(&rendered);
            return (p.clone(), p);
        }

        // 2. Otherwise declared_path is a fixed target (e.g. "docs/history/AUDIT_REPORT.html").
        // We create an immutable versioned file and treat declared_path as the canonical latest pointer!
        let path_obj = Path::new(declared);
        let parent_dir = path_obj.parent().unwrap_or_else(|| Path::new(""));
        let stem = path_obj
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("deliverable");
        let ext = path_obj
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or(&ctx.ext);

        let mut updated_ctx = ctx.clone();
        updated_ctx.original_stem = Some(stem.to_string());
        if updated_ctx.ext.is_empty() {
            updated_ctx.ext = ext.to_string();
        }

        let pattern = if parent_dir.as_os_str().is_empty() {
            "artifacts/{project}_{branch}_{short_sha}_{timestamp}_{stem}.{ext}".to_string()
        } else {
            format!(
                "{}/artifacts/{{project}}_{{branch}}_{{short_sha}}_{{timestamp}}_{{stem}}.{{ext}}",
                parent_dir.display()
            )
        };

        let versioned_str = self.render_template(&pattern, &updated_ctx);
        let versioned_path = PathBuf::from(versioned_str);
        let pointer_path = path_obj.to_path_buf();

        (versioned_path, pointer_path)
    }

    /// Render an arbitrary naming template.
    pub fn render_template(&self, template: &str, ctx: &TemplateContext) -> String {
        let timestamp = Utc::now().format("%Y%m%dT%H%M%SZ").to_string();
        let date = Utc::now().format("%Y%m%d").to_string();

        let branch = ctx
            .branch
            .as_deref()
            .map(sanitize_path_segment)
            .unwrap_or_else(|| "detached".to_string());

        let short_sha = ctx
            .commit
            .as_deref()
            .map(|sha| {
                if sha.len() >= 7 {
                    sha[..7].to_string()
                } else {
                    sha.to_string()
                }
            })
            .unwrap_or_else(|| "uncommitted".to_string());

        let project = sanitize_path_segment(if ctx.project.is_empty() {
            "project"
        } else {
            &ctx.project
        });

        let agent = sanitize_path_segment(if ctx.agent.is_empty() {
            "agent"
        } else {
            &ctx.agent
        });

        let stem = ctx
            .original_stem
            .as_deref()
            .map(sanitize_path_segment)
            .unwrap_or_else(|| agent.clone());

        let ext = ctx.ext.trim_start_matches('.');

        template
            .replace("{project}", &project)
            .replace("{branch}", &branch)
            .replace("{short_sha}", &short_sha)
            .replace("{agent}", &agent)
            .replace("{stem}", &stem)
            .replace("{timestamp}", &timestamp)
            .replace("{date}", &date)
            .replace("{ext}", ext)
    }

    /// Create or atomically update a link/pointer pointing to `target_file`.
    /// On Unix: creates a relative symlink via temporary symlink + atomic rename.
    /// On Windows or if symlinks fail: creates an atomic copy via write_atomic.
    pub async fn update_pointer(target_file: &Path, pointer: &Path) -> std::io::Result<()> {
        crate::fs_atomic::replace_symlink_atomic_async(
            target_file.to_path_buf(),
            pointer.to_path_buf(),
        )
        .await
    }

    /// Extract Git context (branch, commit, dirty) for a working directory.
    pub async fn detect_git_context(cwd: &Path) -> (Option<String>, Option<String>, bool) {
        let head_res = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("HEAD")
            .current_dir(cwd)
            .output()
            .await;

        let commit = match head_res {
            Ok(out) if out.status.success() => {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if s.len() >= 7 {
                    Some(s)
                } else {
                    None
                }
            }
            _ => None,
        };

        let branch_res = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("--abbrev-ref")
            .arg("HEAD")
            .current_dir(cwd)
            .output()
            .await;

        let branch = match branch_res {
            Ok(out) if out.status.success() => {
                let b = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if b == "HEAD" {
                    None
                } else {
                    Some(b)
                }
            }
            _ => None,
        };

        let status_res = tokio::process::Command::new("git")
            .arg("status")
            .arg("--porcelain")
            .current_dir(cwd)
            .output()
            .await;

        let dirty = match status_res {
            Ok(out) if out.status.success() => !out.stdout.is_empty(),
            _ => false,
        };

        (branch, commit, dirty)
    }

    /// Extract a canonical project slug from git or workspace folder name.
    pub async fn detect_project_slug(cwd: &Path) -> String {
        let toplevel_res = tokio::process::Command::new("git")
            .arg("rev-parse")
            .arg("--show-toplevel")
            .current_dir(cwd)
            .output()
            .await;

        if let Ok(out) = toplevel_res {
            if out.status.success() {
                let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if let Some(name) = Path::new(&top).file_name().and_then(|n| n.to_str()) {
                    return sanitize_path_segment(name);
                }
            }
        }

        if let Some(name) = cwd.file_name().and_then(|n| n.to_str()) {
            sanitize_path_segment(name)
        } else {
            "project".to_string()
        }
    }
}

/// Helper to compute relative diff path without external crate
/// (used by the unix symlink fast path in `fs_atomic`).
#[cfg(unix)]
pub(crate) mod pathdiff {
    use std::path::{Component, Path, PathBuf};

    pub fn diff_paths<P, B>(path: P, base: B) -> Option<PathBuf>
    where
        P: AsRef<Path>,
        B: AsRef<Path>,
    {
        let path = path.as_ref();
        let base = base.as_ref();

        if path.is_absolute() != base.is_absolute() {
            if path.is_absolute() {
                Some(path.to_path_buf())
            } else {
                None
            }
        } else {
            let mut ita = path.components();
            let mut itb = base.components();
            let mut comps: Vec<Component> = vec![];

            loop {
                match (ita.next(), itb.next()) {
                    (None, None) => break,
                    (Some(a), None) => {
                        comps.push(a);
                        comps.extend(ita.by_ref());
                        break;
                    }
                    (None, _) => comps.push(Component::ParentDir),
                    (Some(a), Some(b)) if comps.is_empty() && a == b => (),
                    (Some(a), Some(Component::CurDir)) => comps.push(a),
                    (Some(_), Some(Component::ParentDir)) => return None,
                    (Some(a), Some(_)) => {
                        comps.push(Component::ParentDir);
                        for _ in itb {
                            comps.push(Component::ParentDir);
                        }
                        comps.push(a);
                        comps.extend(ita.by_ref());
                        break;
                    }
                }
            }
            Some(comps.iter().map(|c| c.as_os_str()).collect())
        }
    }
}

/// Maximum byte length of a sanitized path segment; longer inputs are
/// clamped with a short digest suffix so distinct long inputs stay distinct
/// and the resulting path cannot fail at the filesystem layer (#455).
const SEGMENT_MAX_BYTES: usize = 64;

/// Replace characters that are invalid in filenames and branch paths.
///
/// Hardening (#455): bare dot segments (`.` / `..`) are navigation, not
/// names — they collapse to `default`; output is ASCII-lowercased so two
/// inputs differing only in case cannot collide on case-insensitive
/// filesystems; and segments are clamped to a byte budget with a digest
/// suffix instead of failing at the filesystem layer.
fn sanitize_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
            out.push(c);
        } else if c == '/' || c == '\\' || c == ':' || c == ' ' {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_ascii_lowercase();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return "default".to_string();
    }
    if trimmed.len() <= SEGMENT_MAX_BYTES {
        return trimmed;
    }
    // Deterministic digest suffix keeps long distinct inputs distinct.
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::hash::Hash::hash(&trimmed, &mut hasher);
    let digest = format!("{:016x}", std::hash::Hasher::finish(&hasher));
    let keep = SEGMENT_MAX_BYTES - 1 - 8;
    let cut = trimmed
        .char_indices()
        .map(|(i, _)| i)
        .take_while(|i| *i <= keep)
        .last()
        .unwrap_or(0);
    format!("{}-{}", &trimmed[..cut], &digest[..8])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_render_template_substitution() {
        let engine = NamingTemplateEngine::new();
        let ctx = TemplateContext {
            project: "kervan-personal".to_string(),
            branch: Some("feat/catalog-v1".to_string()),
            commit: Some("fe1ed9b312345678".to_string()),
            git_dirty: false,
            agent: "auditor".to_string(),
            team_id: Some("team-123".to_string()),
            ext: "html".to_string(),
            original_stem: None,
        };

        let rendered =
            engine.render_template("reports/{project}_{branch}_{short_sha}_{agent}.{ext}", &ctx);

        assert_eq!(
            rendered,
            "reports/kervan-personal_feat-catalog-v1_fe1ed9b_auditor.html"
        );
    }

    #[test]
    fn test_resolve_artifact_paths_fixed_name() {
        let engine = NamingTemplateEngine::new();
        let ctx = TemplateContext {
            project: "kervan".to_string(),
            branch: Some("master".to_string()),
            commit: Some("123456789".to_string()),
            git_dirty: false,
            agent: "final-doc".to_string(),
            team_id: None,
            ext: "html".to_string(),
            original_stem: None,
        };

        let (versioned, pointer) =
            engine.resolve_artifact_paths("docs/history/AUDIT_REPORT.html", &ctx);

        assert_eq!(pointer, PathBuf::from("docs/history/AUDIT_REPORT.html"));
        let v_str = versioned.to_string_lossy();
        assert!(v_str.starts_with("docs/history/artifacts/kervan_master_1234567_"));
        // Stems are ASCII-lowercased by sanitize_path_segment (#455) so two
        // case variants of the same name cannot collide on a
        // case-insensitive filesystem.
        assert!(v_str.ends_with("_audit_report.html"));
    }

    #[test]
    fn test_resolve_artifact_paths_with_template() {
        let engine = NamingTemplateEngine::new();
        let ctx = TemplateContext {
            project: "kervan".to_string(),
            branch: Some("master".to_string()),
            commit: Some("abcdef123".to_string()),
            git_dirty: false,
            agent: "merger".to_string(),
            team_id: None,
            ext: "md".to_string(),
            original_stem: None,
        };

        let (versioned, pointer) =
            engine.resolve_artifact_paths("reports/{project}_{agent}.{ext}", &ctx);

        assert_eq!(versioned, PathBuf::from("reports/kervan_merger.md"));
        assert_eq!(pointer, PathBuf::from("reports/kervan_merger.md"));
    }

    #[tokio::test]
    async fn test_update_pointer_creates_valid_target() {
        let temp = tempfile::tempdir().unwrap();
        let target_file = temp.path().join("artifacts/test_report.html");
        let pointer = temp.path().join("latest_report.html");

        tokio::fs::create_dir_all(target_file.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&target_file, "Hello World").await.unwrap();

        NamingTemplateEngine::update_pointer(&target_file, &pointer)
            .await
            .unwrap();

        assert!(pointer.exists());
        let content = tokio::fs::read_to_string(&pointer).await.unwrap();
        assert_eq!(content, "Hello World");
    }

    /// #455: bare dot segments are navigation, not names.
    #[test]
    fn test_sanitize_rejects_dot_segments() {
        assert_eq!(sanitize_path_segment("."), "default");
        assert_eq!(sanitize_path_segment(".."), "default");
        assert_eq!(sanitize_path_segment("..."), "...");
    }

    /// #455: case folding keeps case-insensitive filesystems collision-free.
    #[test]
    fn test_sanitize_folds_case() {
        assert_eq!(sanitize_path_segment("Feature"), "feature");
        assert_eq!(sanitize_path_segment("FEATURE-BRANCH"), "feature-branch");
    }

    /// #455: long segments clamp to the byte budget with a digest suffix;
    /// distinct long inputs stay distinct.
    #[test]
    fn test_sanitize_clamps_long_segments() {
        let long = "a".repeat(200);
        let clamped = sanitize_path_segment(&long);
        assert!(clamped.len() <= 64 + 1, "clamped to the byte budget");
        let long2 = format!("{}b", "a".repeat(200));
        let clamped2 = sanitize_path_segment(&long2);
        assert_ne!(clamped, clamped2, "distinct inputs stay distinct");
    }
}
