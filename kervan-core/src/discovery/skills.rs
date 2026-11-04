use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::fs;

/// A discovered skill
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillInfo {
    pub name: String,
    pub path: String,
    pub source: String, // "user", "project", "managed"
    pub description: Option<String>,
}

/// Scan for skills in standard directories relative to cwd and home.
/// Skills are markdown files in .kervan/skills/ directories.
/// Directory format: skill-name/SKILL.md or skill-name.md
pub async fn discover_skills(cwd: &Path) -> Vec<SkillInfo> {
    let mut skills = Vec::new();

    // Project skills: <cwd>/.kervan/skills/
    let skills_dir = cwd.join(".kervan").join("skills");
    if let Ok(entries) = scan_skills_dir(&skills_dir, "project").await {
        skills.extend(entries);
    }

    // User skills: ~/.kervan/skills/
    if let Some(home) = dirs_path() {
        let user_skills = home.join(".kervan").join("skills");
        if let Ok(entries) = scan_skills_dir(&user_skills, "user").await {
            skills.extend(entries);
        }

        // Plugin skills: scan ~/.kervan/plugins/*/skills/
        let user_plugins = home.join(".kervan").join("plugins");
        if let Ok(plugin_skills) = scan_plugin_skills(&user_plugins).await {
            skills.extend(plugin_skills);
        }
    }

    // Project plugin skills: <cwd>/.kervan/plugins/*/skills/
    let project_plugins = cwd.join(".kervan").join("plugins");
    if let Ok(plugin_skills) = scan_plugin_skills(&project_plugins).await {
        skills.extend(plugin_skills);
    }

    // Deterministic order regardless of filesystem readdir order: prompt
    // builders and team sub-agents rely on stable, reproducible output.
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// Scan all plugins in a plugins directory for skills subdirectories.
async fn scan_plugin_skills(plugins_dir: &Path) -> Result<Vec<SkillInfo>, std::io::Error> {
    let mut skills = Vec::new();
    let mut entries = fs::read_dir(plugins_dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_type().await?.is_dir() {
            continue;
        }
        let plugin_name = entry.file_name().to_string_lossy().to_string();
        let skills_subdir = entry.path().join("skills");
        let source = format!("plugin:{}", plugin_name);
        if let Ok(plugin_skills) = scan_skills_dir(&skills_subdir, &source).await {
            skills.extend(plugin_skills);
        }
    }
    Ok(skills)
}

/// Scan a single skills directory for skill files.
async fn scan_skills_dir(dir: &Path, source: &str) -> Result<Vec<SkillInfo>, std::io::Error> {
    let mut skills = Vec::new();

    let mut entries = fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let file_type = entry.file_type().await?;

        if file_type.is_dir() {
            // Directory format: skill-name/SKILL.md
            let skill_file = path.join("SKILL.md");
            if skill_file.exists() {
                let name = entry.file_name().to_string_lossy().to_string();
                let description = read_skill_description(&skill_file).await;
                skills.push(SkillInfo {
                    name,
                    path: skill_file.to_string_lossy().to_string(),
                    source: source.to_string(),
                    description,
                });
            }
        } else if file_type.is_file() {
            // File format: skill-name.md
            let name_os = entry.file_name();
            let name_str = name_os.to_string_lossy();
            if name_str.ends_with(".md") && name_str != "README.md" {
                let name = name_str.trim_end_matches(".md").to_string();
                let description = read_skill_description(&path).await;
                skills.push(SkillInfo {
                    name,
                    path: path.to_string_lossy().to_string(),
                    source: source.to_string(),
                    description,
                });
            }
        }
    }

    Ok(skills)
}

/// Read the first non-frontmatter line as description.
async fn read_skill_description(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).await.ok()?;
    let mut in_frontmatter = false;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed == "---" {
            in_frontmatter = !in_frontmatter;
            continue;
        }
        if in_frontmatter {
            // Check for "description:" in frontmatter
            if let Some(desc) = trimmed.strip_prefix("description:") {
                let desc = desc.trim().trim_matches('"').trim_matches('\'');
                if !desc.is_empty() {
                    return Some(desc.to_string());
                }
            }
            continue;
        }
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            return Some(trimmed.chars().take(120).collect());
        }
        if let Some(heading) = trimmed.strip_prefix('#') {
            return Some(heading.trim().chars().take(120).collect());
        }
    }
    None
}

fn dirs_path() -> Option<PathBuf> {
    std::env::var("HOME").ok().map(PathBuf::from)
}

/// Load skill list (names + descriptions only) into system prompt.
/// Full skill content is loaded on demand via the Skill tool.
/// Returns None if no skills are found.
pub async fn load_skills_for_prompt(cwd: &Path) -> Option<String> {
    let skills = discover_skills(cwd).await;
    if skills.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("# Loaded Skills\n\nThe following skills are available. Their full instructions can be loaded with the Skill tool when needed.\n".to_string());

    for skill in &skills {
        let desc = skill.description.as_deref().unwrap_or("(no description)");
        lines.push(format!("- **{}** [{}]: {}", skill.name, skill.source, desc));
    }

    lines.push(format!("\nUse `Skill(skill: \"<name>\")` to load a skill's full instructions. Use `Skill(skill: \"__list__\")` to refresh this list. ({})", skills.len()));

    Some(lines.join("\n"))
}

/// Lean variant of [`load_skills_for_prompt`] for team sub-agents (#141):
/// one line per skill — `- {name} ({source})` — with NO descriptions, so a
/// large skill library stops costing a paragraph of tokens per sub-agent
/// turn. Full instructions remain one Skill tool call away.
/// Returns None if no skills are found.
pub async fn load_skills_for_prompt_lean(cwd: &Path) -> Option<String> {
    let skills = discover_skills(cwd).await;
    if skills.is_empty() {
        return None;
    }

    let mut lines = Vec::new();
    lines.push("# Skills (names only) — load with Skill tool when needed.\n".to_string());

    for skill in &skills {
        lines.push(format!("- {} ({})", skill.name, skill.source));
    }

    lines.push(format!("\nUse `Skill(skill: \"<name>\")` to load a skill's full instructions. Use `Skill(skill: \"__list__\")` to refresh this list. ({})", skills.len()));

    Some(lines.join("\n"))
}

#[cfg(test)]
mod lean_prompt_tests {
    use super::*;

    async fn write_skill(dir: &Path, name: &str, description: &str) {
        let skill_dir = dir.join(".kervan").join("skills").join(name);
        tokio::fs::create_dir_all(&skill_dir).await.unwrap();
        let md = format!(
            "---\nname: {}\ndescription: {}\n---\n\n# {}\n\nBody.\n",
            name, description, name
        );
        tokio::fs::write(skill_dir.join("SKILL.md"), md)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn lean_prompt_is_names_only_deterministic_and_shorter() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cwd = tmp.path();
        write_skill(
            cwd,
            "alpha-skill",
            "Alpha does long-running things and explains them verbosely.",
        )
        .await;
        write_skill(
            cwd,
            "beta-skill",
            "Beta does other things with an equally verbose description.",
        )
        .await;

        let full = load_skills_for_prompt(cwd).await.expect("full prompt");
        let lean = load_skills_for_prompt_lean(cwd).await.expect("lean prompt");

        // Measurement output for the #141 PR body (includes the real
        // HOME skill set on this machine).
        println!("full skill prompt: {} chars", full.len());
        println!("lean skill prompt: {} chars", lean.len());

        // Zero descriptions; one `- name (source)` line per skill.
        for desc in ["Alpha does long-running things", "Beta does other things"] {
            assert!(!lean.contains(desc), "lean prompt leaked a description");
            assert!(full.contains(desc));
        }
        assert!(lean.contains("- alpha-skill (project)"));
        assert!(lean.contains("- beta-skill (project)"));
        assert!(!lean.contains("**"));

        // Deterministic order.
        assert!(lean.find("alpha-skill").unwrap() < lean.find("beta-skill").unwrap());

        // Strictly shorter over the same discovery set.
        assert!(lean.len() < full.len());
    }

    #[tokio::test]
    async fn no_skills_yields_none() {
        let tmp = tempfile::TempDir::new().unwrap();
        // HOME may contribute skills in a real environment; the None
        // contract only applies when discovery finds nothing at all.
        if discover_skills(tmp.path()).await.is_empty() {
            assert!(load_skills_for_prompt(tmp.path()).await.is_none());
            assert!(load_skills_for_prompt_lean(tmp.path()).await.is_none());
        }
    }
}
