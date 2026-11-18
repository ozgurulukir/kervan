use kervan_core::engine::cron::{CronJob, CronManager, MAX_CRON_JOBS};

#[tokio::test]
async fn save_roundtrip_is_atomic_and_complete() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cron.json");
    let manager = CronManager::new_with_path(path.clone());
    manager
        .add_job(
            "nightly".to_string(),
            "check".to_string(),
            "daily 03:00".to_string(),
            Some(temp.path().to_string_lossy().to_string()),
        )
        .await
        .expect("add job");
    let content = std::fs::read_to_string(&path).expect("state file exists");
    let parsed: Vec<CronJob> = serde_json::from_str(&content).expect("valid JSON");
    assert_eq!(parsed.len(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "state file must be owner-only");
    }
}

#[tokio::test]
async fn add_job_rejects_missing_cwd() {
    let temp = tempfile::tempdir().unwrap();
    let manager = CronManager::new_with_path(temp.path().join("cron.json"));
    let err = manager
        .add_job(
            "ghost".to_string(),
            "x".to_string(),
            "every 1h".to_string(),
            Some(temp.path().join("nope").to_string_lossy().to_string()),
        )
        .await
        .expect_err("missing cwd must be rejected");
    assert!(err.contains("Invalid cwd"), "error names the cwd: {err}");
}

#[tokio::test]
async fn add_job_enforces_the_job_cap() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("cron.json");
    let jobs: Vec<CronJob> = (0..MAX_CRON_JOBS)
        .map(|i| CronJob {
            id: format!("j{i:03}"),
            name: format!("job-{i}"),
            prompt: "p".to_string(),
            schedule: "every 1h".to_string(),
            cwd: Some(temp.path().to_string_lossy().to_string()),
            enabled: false,
            created_at: "2026-01-01T00:00:00Z".to_string(),
            last_run: None,
            last_result: None,
        })
        .collect();
    std::fs::write(&path, serde_json::to_string(&jobs).unwrap()).unwrap();
    let manager = CronManager::new_with_path(path);
    let err = manager
        .add_job(
            "overflow".to_string(),
            "p".to_string(),
            "every 1h".to_string(),
            Some(temp.path().to_string_lossy().to_string()),
        )
        .await
        .expect_err("the cap must refuse new jobs");
    assert!(err.contains("job cap"), "error names the cap: {err}");
}
