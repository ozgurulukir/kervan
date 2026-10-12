#[cfg(test)]
mod tests {
    use super::super::skills::*;
    use tempfile::tempdir;
    use tokio::fs;

    #[tokio::test]
    async fn test_discover_skills_empty() {
        let dir = tempdir().unwrap();
        let skills = discover_skills(dir.path()).await;
        // User-level (~/.baoclaw) dirs are scanned too, so we cannot assert
        // the whole list is empty. The invariant: an EMPTY project dir
        // contributes zero skills.
        let prefix = dir.path().to_string_lossy().to_string();
        assert!(
            skills.iter().all(|s| !s.path.starts_with(&prefix)),
            "empty project dir produced skills: {:?}",
            skills
        );
    }

    #[tokio::test]
    async fn test_discover_skills_project() {
        let dir = tempdir().unwrap();
        let skills_dir = dir.path().join(".baoclaw").join("skills");
        fs::create_dir_all(&skills_dir).await.unwrap();

        fs::write(skills_dir.join("test-skill.md"), "Skill content")
            .await
            .unwrap();

        let skills = discover_skills(dir.path()).await;
        let s = skills.iter().find(|s| s.name == "test-skill");
        assert!(s.is_some());
        let sk = s.unwrap();
        assert_eq!(sk.source, "project");
    }

    #[tokio::test]
    async fn test_discover_skills_directory_format() {
        let dir = tempdir().unwrap();
        let skill_dir = dir
            .path()
            .join(".baoclaw")
            .join("skills")
            .join("team-orchestration");
        fs::create_dir_all(&skill_dir).await.unwrap();

        fs::write(
            skill_dir.join("SKILL.md"),
            "---\nname: team-orchestration\ndescription: Multi-agent DAG orchestration\n---\n# Guide",
        )
        .await
        .unwrap();

        let skills = discover_skills(dir.path()).await;
        let s = skills.iter().find(|s| s.name == "team-orchestration");
        assert!(s.is_some());
        let sk = s.unwrap();
        assert_eq!(sk.source, "project");
        assert_eq!(
            sk.description.as_deref(),
            Some("Multi-agent DAG orchestration")
        );
    }
}
