use super::*;
use std::io::{self, Write};
use std::sync::{Arc, Mutex};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::EnvFilter;

/// Regression: without a save lock, two concurrent registrations could
/// each snapshot the entries after their own mutation but persist in the
/// opposite order, leaving only one entry on disk (lost update).
#[tokio::test]
async fn test_concurrent_registers_persist_every_mutation() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = std::sync::Arc::new(ProjectRegistry::new_with_path(file.clone()));

    let mut tasks = Vec::new();
    for i in 0..20 {
        let reg = std::sync::Arc::clone(&reg);
        tasks.push(tokio::spawn(async move {
            reg.register(format!("/proj/{}", i), format!("Project {}", i))
                .await
                .unwrap();
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }

    let reloaded = ProjectRegistry::new_with_path(file);
    assert_eq!(reloaded.list().await.len(), 20);
}

#[tokio::test]
async fn list_order_is_recency_and_index_resolution_uses_the_same_list() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let seed = serde_json::json!([
        { "id": "old", "cwd": "/workspace/old", "description": "old",
          "created_at": "2026-01-01T00:00:00Z", "last_accessed": "2026-01-02T00:00:00Z" },
        { "id": "newest", "cwd": "/workspace/newest", "description": "newest",
          "created_at": "2026-01-01T00:00:00Z", "last_accessed": "2026-02-01T00:00:00Z" },
        { "id": "never", "cwd": "/workspace/never", "description": "never",
          "created_at": "2026-03-01T00:00:00Z", "last_accessed": null },
    ]);
    std::fs::write(&file, seed.to_string()).unwrap();
    let reg = ProjectRegistry::new_with_path(file);

    let listed = reg.list().await;
    let ids: Vec<&str> = listed.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["newest", "old", "never"]);

    // This is the exact expression `scm_projects_remove` uses for an index:
    // list()[n - 1]. The display order above and this lookup cannot disagree.
    assert_eq!(listed[0].id, "newest");
    assert_eq!(listed[1].id, "old");
}

#[tokio::test]
async fn test_remove_persists_and_never_touches_the_directory() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let dir = temp.path().join("workspace");
    std::fs::create_dir_all(&dir).unwrap();
    let reg = ProjectRegistry::new_with_path(file.clone());
    reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));

    let a = reg
        .register(dir.to_string_lossy().to_string(), "A".to_string())
        .await
        .unwrap();
    let _b = reg
        .register("/workspace/b".to_string(), "B".to_string())
        .await
        .unwrap();

    let removed = reg.remove(&a.id[..4]).await.unwrap();
    assert_eq!(removed.id, a.id);
    assert!(
        dir.is_dir(),
        "removal is registry state only — the directory survives"
    );

    let reloaded = ProjectRegistry::new_with_path(file);
    let remaining = reloaded.list().await;
    assert_eq!(remaining.len(), 1, "removal survives a restart");
    assert_eq!(remaining[0].description, "B");
}

#[tokio::test]
async fn test_remove_fails_closed_on_missing_empty_and_ambiguous_ids() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    // Controlled ids so a shared prefix is guaranteed, not probabilistic.
    let seed = serde_json::json!([
        { "id": "abcd0001", "cwd": "/workspace/aa", "description": "A",
          "created_at": "2026-01-01T00:00:00Z", "last_accessed": null },
        { "id": "abcd0002", "cwd": "/workspace/ab", "description": "B",
          "created_at": "2026-01-01T00:00:00Z", "last_accessed": null },
    ]);
    std::fs::write(&file, seed.to_string()).unwrap();
    let reg = ProjectRegistry::new_with_path(file);
    reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));

    assert!(reg
        .remove("")
        .await
        .unwrap_err()
        .contains("cannot be empty"));
    assert!(reg
        .remove("nope")
        .await
        .unwrap_err()
        .contains("No project matching"));
    let err = reg.remove("abcd").await.unwrap_err();
    assert!(err.contains("Ambiguous prefix"), "{err}");
    // An exact id wins over the ambiguous prefix.
    assert_eq!(reg.remove("abcd0001").await.unwrap().id, "abcd0001");
    assert_eq!(reg.list().await.len(), 1);
}

#[tokio::test]
async fn test_remove_refuses_a_project_with_a_running_team() {
    use crate::engine::team::types::{AgentTeam, TeamStatus};
    use crate::engine::team::TeamManager;

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register("/workspace/live".to_string(), "Live".to_string())
        .await
        .unwrap();
    let teams = Arc::new(TeamManager::new());
    reg.set_team_manager(Arc::clone(&teams));

    let mut team = AgentTeam::new("team-1", "work");
    team.status = TeamStatus::Running;
    team = team.with_cwd("/workspace/live");
    teams.store_team(team).await;

    let err = reg.remove(&project.id).await.unwrap_err();
    assert!(err.contains("active team run"), "{err}");
    assert_eq!(
        reg.list().await.len(),
        1,
        "a refused removal changes nothing"
    );

    // A finished team on the same cwd must not block removal.
    let mut team = AgentTeam::new("team-1", "work");
    team.status = TeamStatus::Completed;
    team = team.with_cwd("/workspace/live");
    teams.store_team(team).await;
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}

/// Regression: the daemon stores a team snapshot *before* running it, so the
/// stored copy stays `Pending`; the live execution is tracked by an active
/// handle. A guard that only looks at `status == Running` never fires and the
/// IPC surface can remove a project with a running team.
#[tokio::test]
async fn test_remove_refuses_a_project_with_an_active_team_handle() {
    use crate::engine::team::manager::ActiveTeamHandle;
    use crate::engine::team::types::AgentTeam;
    use crate::engine::team::{CheckpointGate, TeamManager};

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register("/workspace/live".to_string(), "Live".to_string())
        .await
        .unwrap();
    let teams = Arc::new(TeamManager::new());
    reg.set_team_manager(Arc::clone(&teams));

    // A stored snapshot plus a registered live handle (the executor now
    // publishes Running itself; the refusal only needs the live handle).
    teams
        .store_team(AgentTeam::new("team-active", "work").with_cwd("/workspace/live"))
        .await;
    let (event_tx, _) = tokio::sync::broadcast::channel(1);
    let (abort_tx, _) = tokio::sync::watch::channel(false);
    let generation = teams
        .register_active(ActiveTeamHandle {
            team_id: "team-active".to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0, // re-stamped by register_active
        })
        .await;

    let err = reg.remove(&project.id).await.unwrap_err();
    assert!(err.contains("active team run"), "{err}");
    assert_eq!(
        reg.list().await.len(),
        1,
        "a refused removal changes nothing"
    );

    // Once the run ends, the same removal succeeds.
    teams
        .unregister_active_owned("team-active", generation)
        .await;
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}

#[tokio::test]
async fn test_find_project_resolution_variants() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file);

    let p1 = reg
        .register(
            "/workspace/apps/backend-api".to_string(),
            "Backend Core Service".to_string(),
        )
        .await
        .unwrap();

    let _p2 = reg
        .register(
            "/workspace/apps/web-client".to_string(),
            "Frontend React UI".to_string(),
        )
        .await
        .unwrap();

    // 1. Find by ID prefix
    let found = reg.find_project(&p1.id[..4]).await.unwrap();
    assert_eq!(found.id, p1.id);

    // 2. Find by directory basename
    let found_basename = reg.find_project("backend-api").await.unwrap();
    assert_eq!(found_basename.id, p1.id);

    let found_web = reg.find_project("web-client").await.unwrap();
    assert_eq!(found_web.description, "Frontend React UI");

    // 3. Find by description substring
    let found_desc = reg.find_project("React UI").await.unwrap();
    assert_eq!(found_desc.cwd, "/workspace/apps/web-client");

    // 4. Find by exact CWD
    let found_cwd = reg
        .find_project("/workspace/apps/backend-api")
        .await
        .unwrap();
    assert_eq!(found_cwd.id, p1.id);

    // 5. Trailing slash normalization
    let found_trailing_slash = reg.find_project("backend-api/").await.unwrap();
    assert_eq!(found_trailing_slash.id, p1.id);
    let found_cwd_slash = reg
        .find_project("/workspace/apps/backend-api/")
        .await
        .unwrap();
    assert_eq!(found_cwd_slash.id, p1.id);

    // 6. Query not found
    let not_found = reg.find_project("non-existent").await;
    assert!(not_found.is_err());
    assert!(not_found
        .unwrap_err()
        .contains("No registered project matching 'non-existent'"));

    // 6. Ambiguous query error
    let _p3 = reg
        .register(
            "/workspace/libs/backend-common".to_string(),
            "Backend Utilities".to_string(),
        )
        .await
        .unwrap();
    let ambig = reg.find_project("Backend").await;
    assert!(ambig.is_err());
    assert!(ambig.unwrap_err().contains("Ambiguous project"));
}

/// Capture `warn`-level lifecycle lines emitted synchronously during `run`
/// with a scoped subscriber, so parallel tests never contend for a global one.
#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

struct BufWriter(Arc<Mutex<Vec<u8>>>);

impl Write for BufWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for SharedBuf {
    type Writer = BufWriter;

    fn make_writer(&'a self) -> Self::Writer {
        BufWriter(Arc::clone(&self.0))
    }
}

fn capture_warnings<T>(run: impl FnOnce() -> T) -> (T, String) {
    let buf = SharedBuf::default();
    let subscriber = tracing_subscriber::registry()
        .with(EnvFilter::new("warn"))
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(buf.clone()),
        );
    let value = tracing::subscriber::with_default(subscriber, run);
    let logs =
        String::from_utf8_lossy(&buf.0.lock().unwrap_or_else(|e| e.into_inner())).into_owned();
    (value, logs)
}

/// Sibling files a corrupt-registry load quarantined aside.
fn quarantined_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with("projects.json.corrupt-"))
        })
        .collect();
    files.sort();
    files
}

/// Regression (#1434): a truncated `projects.json` must be quarantined
/// aside with its original bytes intact — never silently treated as an
/// empty registry whose next save overwrites the only copy.
#[tokio::test]
async fn corrupt_projects_json_is_quarantined_and_preserved_aside() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let truncated = r#"[{"id":"abcd1234","cwd":"/workspace/a","description":"A","created_at":"2026-01-01T00:00:00Z","last_accessed":null},{"id":"trunc"#;
    std::fs::write(&file, truncated).unwrap();

    let (reg, warnings) = capture_warnings(|| ProjectRegistry::new_with_path(file.clone()));
    assert!(
        warnings.contains("WARN") && warnings.contains("corrupt"),
        "corruption emits a warning: {warnings}"
    );
    assert!(
        reg.list().await.is_empty(),
        "a corrupt registry loads empty (after quarantine)"
    );
    assert!(
        !file.exists(),
        "the corrupt file was moved aside, not left in place"
    );

    let quarantined = quarantined_files(temp.path());
    assert_eq!(quarantined.len(), 1, "exactly one quarantine aside");
    assert!(
        warnings.contains(&quarantined[0].display().to_string()),
        "the warning names the quarantine destination: {warnings}"
    );
    assert_eq!(
        std::fs::read_to_string(&quarantined[0]).unwrap(),
        truncated,
        "the original bytes survive aside untouched"
    );

    // The next save writes a fresh registry; it must not overwrite the
    // quarantined original.
    reg.register("/workspace/new".to_string(), "New".to_string())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&quarantined[0]).unwrap(),
        truncated,
        "the next save leaves the quarantined bytes alone"
    );
    let reloaded = ProjectRegistry::new_with_path(file).list().await;
    assert_eq!(reloaded.len(), 1);
    assert_eq!(reloaded[0].description, "New");
}

/// Legacy-shaped entries (fields added after the file was written) load
/// via per-field `#[serde(default)]` instead of failing the whole parse —
/// and a successful load neither quarantines nor rewrites the file.
#[tokio::test]
async fn legacy_shaped_entries_load_without_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let seed = r#"[{"id":"legacy1","cwd":"/workspace/legacy"},{"id":"legacy2","cwd":"/workspace/l2","description":"only desc"}]"#;
    std::fs::write(&file, seed).unwrap();

    let (reg, warnings) = capture_warnings(|| ProjectRegistry::new_with_path(file.clone()));
    assert!(
        warnings.is_empty(),
        "legacy shapes emit no warning: {warnings}"
    );
    let listed = reg.list().await;
    assert_eq!(listed.len(), 2);
    let first = listed.iter().find(|e| e.id == "legacy1").unwrap();
    assert_eq!(first.description, "");
    assert_eq!(first.created_at, "");
    assert_eq!(first.last_accessed, None);
    let second = listed.iter().find(|e| e.id == "legacy2").unwrap();
    assert_eq!(second.description, "only desc");
    assert_eq!(second.created_at, "");
    assert_eq!(second.last_accessed, None);

    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        seed,
        "a loadable legacy file is left exactly as written"
    );
    assert!(
        quarantined_files(temp.path()).is_empty(),
        "legacy shapes are not corruption — nothing is quarantined"
    );
}

/// ENOENT is a fresh registry, not corruption: loads empty with no
/// quarantine aside and no file created by the load itself.
#[tokio::test]
async fn missing_projects_file_loads_fresh_empty_without_quarantine() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    assert!(!file.exists());

    let (reg, warnings) = capture_warnings(|| ProjectRegistry::new_with_path(file.clone()));
    assert!(warnings.is_empty(), "ENOENT emits no warning: {warnings}");
    assert!(reg.list().await.is_empty());
    assert!(!file.exists(), "loading a missing file creates nothing");
    assert!(
        quarantined_files(temp.path()).is_empty(),
        "a missing file is never conflated with corruption"
    );
}

/// Non-ENOENT read errors (e.g. invalid UTF-8) take the same quarantine path
/// as parse errors, preserving the unreadable bytes aside with a warning.
#[tokio::test]
async fn unreadable_projects_json_is_quarantined_and_preserved_aside() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let raw = b"[{\"id\":\"ok\"}, \xff\xfe]";
    std::fs::write(&file, raw).unwrap();

    let (reg, warnings) = capture_warnings(|| ProjectRegistry::new_with_path(file.clone()));
    assert!(reg.list().await.is_empty());
    assert!(!file.exists(), "the unreadable file was moved aside");
    assert!(
        warnings.contains("WARN") && warnings.contains("corrupt"),
        "an unreadable registry emits a warning: {warnings}"
    );
    let quarantined = quarantined_files(temp.path());
    assert_eq!(quarantined.len(), 1, "exactly one quarantine aside");
    assert_eq!(
        std::fs::read(&quarantined[0]).unwrap(),
        raw,
        "the original bytes survive aside untouched"
    );
    assert!(
        warnings.contains(&quarantined[0].display().to_string()),
        "the warning names the quarantine destination: {warnings}"
    );
}

/// Orphan tmp files a failed save must never leave behind.
fn tmp_files(dir: &std::path::Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|p| {
            p.file_name()
                .is_some_and(|n| n.to_string_lossy().contains(".tmp."))
        })
        .collect();
    files.sort();
    files
}

/// Make `projects.json` unwritable by putting a directory at the rename
/// destination. Unlike chmod, this fails deterministically even when tests run
/// as root: `save_atomic` writes its uuid tmp file, then the rename fails.
fn make_registry_target_unwritable(dir: &std::path::Path) {
    let file = dir.join("projects.json");
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir(&file).unwrap();
}

/// Regression (#1435): every mutation must fail loudly when the registry
/// cannot be persisted, leave in-memory state untouched (no phantom success on
/// later reads), and clean up its uuid tmp file.
#[tokio::test]
async fn persist_failure_propagates_from_every_mutation_and_cleans_tmp_files() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let file = dir.join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));
    let a = reg
        .register("/workspace/a".to_string(), "A".to_string())
        .await
        .unwrap();
    let _b = reg
        .register("/workspace/b".to_string(), "B".to_string())
        .await
        .unwrap();

    make_registry_target_unwritable(dir);

    let err = reg
        .register("/workspace/c".to_string(), "C".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("persist registry"), "{err}");

    let err = reg.touch(&a.cwd).await.unwrap_err();
    assert!(err.contains("persist registry"), "{err}");

    let err = reg
        .update_description(&a.id, "mutated".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("persist registry"), "{err}");

    let err = reg.remove(&a.id).await.unwrap_err();
    assert!(err.contains("persist registry"), "{err}");

    // ensure_registered must not panic on a real persist failure (the old
    // duplicate-race fallback called find_by_cwd().unwrap()).
    let err = reg.ensure_registered(&a.cwd, None).await.unwrap_err();
    assert!(err.contains("persist registry"), "{err}");
    let err = reg
        .ensure_registered("/workspace/c", None)
        .await
        .unwrap_err();
    assert!(err.contains("persist registry"), "{err}");
    assert!(reg.flush().await.unwrap_err().contains("persist registry"));

    let listed = reg.list().await;
    assert_eq!(
        listed.len(),
        2,
        "failed mutations do not change memory state"
    );
    assert_eq!(
        listed.iter().find(|e| e.id == a.id).unwrap().description,
        "A"
    );
    assert!(tmp_files(dir).is_empty(), "no orphaned uuid tmp files");

    // Once the target is writable again, the unchanged in-memory snapshot
    // still persists cleanly.
    std::fs::remove_dir(dir.join("projects.json")).unwrap();
    reg.touch(&a.cwd).await.unwrap();
    assert_eq!(ProjectRegistry::new_with_path(file).list().await.len(), 2);
}

/// A state dir that cannot even be created must surface an error on register,
/// not report success for a change that never reached disk.
#[tokio::test]
async fn uncreatable_state_dir_fails_register_without_tmp_orphans() {
    let temp = tempfile::tempdir().unwrap();
    let blocker = temp.path().join("state-dir");
    std::fs::write(&blocker, b"not a directory").unwrap();
    let reg = ProjectRegistry::new_with_path(blocker.join("projects.json"));

    let err = reg
        .register("/workspace/new".to_string(), "New".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("persist registry"), "{err}");
    assert!(reg.list().await.is_empty());
    assert!(tmp_files(temp.path()).is_empty());
}

/// The empty `state_path` sentinel means "read nothing, write fails": a
/// mutation must return a clear error and must not write a tmp file in cwd.
#[tokio::test]
async fn empty_state_path_sentinel_fails_mutations_without_writing() {
    let reg = ProjectRegistry::new_with_path(PathBuf::new());
    assert!(reg.list().await.is_empty());
    let before = tmp_files(std::path::Path::new("."));

    let err = reg
        .register("/workspace/new".to_string(), "New".to_string())
        .await
        .unwrap_err();
    assert!(
        err.contains("no state root"),
        "sentinel error names the missing state root: {err}"
    );
    assert!(
        err.contains("persist registry"),
        "sentinel error matches the persistence contract: {err}"
    );
    assert!(
        reg.list().await.is_empty(),
        "memory stays consistent with disk"
    );
    assert!(reg.flush().await.unwrap_err().contains("no state root"));
    assert_eq!(
        tmp_files(std::path::Path::new(".")),
        before,
        "no tmp file written in cwd"
    );
}

/// Regression (#1438): concurrent auto-registration on the daemon session
/// path can use different spellings of the same cwd. Every call must finish
/// with an entry or an error, never panic.
#[tokio::test]
async fn ensure_registered_different_spelling_race_never_panics() {
    let temp = tempfile::tempdir().unwrap();
    let work = temp.path().join("workspace");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let canonical = std::fs::canonicalize(&work).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    let file = temp.path().join("projects.json");
    let reg = Arc::new(ProjectRegistry::new_with_path(file.clone()));

    let spellings = [
        canonical_str.clone(),
        format!("{canonical_str}/"),
        format!("{canonical_str}/./"),
        format!("{canonical_str}/sub/.."),
    ];
    let mut tasks = Vec::new();
    for spelling in spellings.iter().cycle().take(12) {
        let reg = Arc::clone(&reg);
        let spelling = spelling.to_string();
        tasks.push(tokio::spawn(async move {
            let result = reg.ensure_registered(&spelling, None).await;
            (spelling, result)
        }));
    }
    for task in tasks {
        let (spelling, result) = task.await.expect("ensure_registered must not panic");
        let (entry, _is_new) =
            result.unwrap_or_else(|err| panic!("ensure_registered({spelling}) failed: {err}"));
        assert_eq!(entry.cwd, spelling);
    }

    let reloaded = ProjectRegistry::new_with_path(file);
    let listed = reloaded.list().await;
    assert_eq!(listed.len(), spellings.len());
    for spelling in &spellings {
        assert!(
            listed.iter().any(|e| e.cwd == *spelling),
            "missing persisted spelling: {spelling}"
        );
    }
}

/// Regression (#1438): when `register` fails on an alternate spelling that
/// `find_by_cwd` does not match, the error fallback must return the error
/// (what the old `find_by_cwd(cwd).await.unwrap()` panicked on), leave memory
/// consistent, and recover once the registry is writable again.
#[tokio::test]
async fn ensure_registered_failed_race_with_different_spelling_returns_error() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let file = dir.join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let canonical = std::fs::canonicalize(dir).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    let a = reg
        .register(canonical_str.clone(), "A".to_string())
        .await
        .unwrap();

    make_registry_target_unwritable(dir);
    let alternate = format!("{canonical_str}/./");
    let err = reg.ensure_registered(&alternate, None).await.unwrap_err();
    assert!(err.contains("persist registry"), "{err}");
    let listed = reg.list().await;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].id, a.id);
    assert!(tmp_files(dir).is_empty());

    std::fs::remove_dir(dir.join("projects.json")).unwrap();
    let (entry, _is_new) = reg.ensure_registered(&alternate, None).await.unwrap();
    assert_eq!(entry.cwd, alternate);
}

/// Regression (#1437): ambiguous prefix on `update_description` lists the
/// candidate ids instead of a bare "Ambiguous prefix" error.
#[tokio::test]
async fn update_description_rejects_ambiguous_prefix_with_candidate_ids() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    std::fs::write(
        &file,
        serde_json::json!([
            { "id": "abcd0001", "cwd": "/workspace/aa", "description": "A",
              "created_at": "2026-01-01T00:00:00Z", "last_accessed": null },
            { "id": "abcd0002", "cwd": "/workspace/ab", "description": "B",
              "created_at": "2026-01-01T00:00:00Z", "last_accessed": null },
        ])
        .to_string(),
    )
    .unwrap();
    let reg = ProjectRegistry::new_with_path(file);

    let err = reg
        .update_description("abcd", "mutated".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("Ambiguous"), "{err}");
    assert!(
        err.contains("abcd0001") && err.contains("abcd0002"),
        "{err}"
    );
}

/// Regression (#1437): `update_description` must use the shared resolver, so
/// flexible queries (e.g. display index) and ambiguity at non-prefix stages
/// agree with `find_project` and every other surface.
#[tokio::test]
async fn update_description_uses_the_shared_resolver() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    std::fs::write(
        &file,
        serde_json::json!([
            { "id": "abcd0001", "cwd": "/workspace/alpha", "description": "Alpha Core",
              "created_at": "2026-01-01T00:00:00Z", "last_accessed": "2026-01-02T00:00:00Z" },
            { "id": "abcd0002", "cwd": "/workspace/beta", "description": "Beta Core",
              "created_at": "2026-01-01T00:00:00Z", "last_accessed": "2026-01-01T00:00:00Z" },
            { "id": "zzzz0003", "cwd": "/workspace/gamma", "description": "Gamma Service",
              "created_at": "2026-01-01T00:00:00Z", "last_accessed": "2026-01-03T00:00:00Z" },
        ])
        .to_string(),
    )
    .unwrap();
    let reg = ProjectRegistry::new_with_path(file.clone());

    let expected = reg.find_project("1").await.unwrap().id;
    assert_eq!(expected, "zzzz0003");
    reg.update_description("1", "Updated".to_string())
        .await
        .unwrap();
    assert_eq!(
        reg.find_project("zzzz0003").await.unwrap().description,
        "Updated"
    );
    assert_eq!(
        ProjectRegistry::new_with_path(file)
            .list()
            .await
            .into_iter()
            .find(|e| e.id == "zzzz0003")
            .unwrap()
            .description,
        "Updated"
    );

    let err = reg
        .update_description("Core", "mutated".to_string())
        .await
        .unwrap_err();
    assert!(err.contains("Ambiguous"), "{err}");
    assert!(
        err.contains("abcd0001") && err.contains("abcd0002"),
        "{err}"
    );
}

/// Regression (#1439): a registry without an attached team manager (any
/// fallback `ProjectRegistry::new()` / `new_with_path()` instance) must fail
/// closed on `remove` instead of skipping the active-team guard.
#[tokio::test]
async fn remove_fails_closed_when_no_team_manager_is_attached() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register("/workspace/live".to_string(), "Live".to_string())
        .await
        .unwrap();

    let err = reg.remove(&project.id).await.unwrap_err();
    assert!(
        err.contains("team manager is not attached"),
        "missing manager must be an explicit error, not a silent skip: {err}"
    );
    assert_eq!(reg.list().await.len(), 1, "failed removal changes nothing");

    reg.set_team_manager(Arc::new(crate::engine::team::TeamManager::new()));
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}

/// Regression (#1439): the guard compares team cwds canonically, so a
/// trailing-slash / dot-segment spelling of the same workspace still matches.
#[tokio::test]
async fn remove_refuses_running_team_with_canonical_spelling_variant() {
    use crate::engine::team::types::{AgentTeam, TeamStatus};
    use crate::engine::team::TeamManager;

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let work = temp.path().join("workspace");
    std::fs::create_dir_all(work.join("sub")).unwrap();
    let canonical = std::fs::canonicalize(&work).unwrap();
    let canonical_str = canonical.to_string_lossy().into_owned();
    let variant = format!("{canonical_str}/sub/..");

    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register(canonical_str.clone(), "Live".to_string())
        .await
        .unwrap();
    let teams = Arc::new(TeamManager::new());
    reg.set_team_manager(Arc::clone(&teams));

    let mut team = AgentTeam::new("team-spelling", "work");
    team.status = TeamStatus::Running;
    teams.store_team(team.with_cwd(&variant)).await;

    let err = reg.remove(&project.id).await.unwrap_err();
    assert!(err.contains("active team run"), "{err}");
    assert_eq!(reg.list().await.len(), 1);

    let mut finished = AgentTeam::new("team-spelling", "work");
    finished.status = TeamStatus::Completed;
    teams.store_team(finished.with_cwd(&variant)).await;
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}

/// Regression (#1439): a symlink spelling of the running team's cwd is the
/// same directory and must refuse removal in both registration directions.
#[cfg(unix)]
#[tokio::test]
async fn remove_refuses_running_team_with_symlink_spelled_cwd() {
    use crate::engine::team::types::{AgentTeam, TeamStatus};
    use crate::engine::team::TeamManager;

    let temp = tempfile::tempdir().unwrap();
    let real = temp.path().join("real-workspace");
    let link = temp.path().join("link-workspace");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let real_str = std::fs::canonicalize(&real)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let link_str = link.to_string_lossy().into_owned();

    let teams = Arc::new(TeamManager::new());
    for (project_cwd, team_cwd) in [
        (real_str.as_str(), link_str.as_str()),
        (link_str.as_str(), real_str.as_str()),
    ] {
        let case = tempfile::tempdir().unwrap();
        let reg = ProjectRegistry::new_with_path(case.path().join("projects.json"));
        let project = reg
            .register(project_cwd.to_string(), "Live".to_string())
            .await
            .unwrap();
        reg.set_team_manager(Arc::clone(&teams));

        let mut team = AgentTeam::new("team-symlink", "work");
        team.status = TeamStatus::Running;
        teams.store_team(team.with_cwd(team_cwd)).await;

        let err = reg.remove(&project.id).await.unwrap_err();
        assert!(err.contains("active team run"), "{err}");
        assert_eq!(reg.list().await.len(), 1, "refused removal changes nothing");
    }

    let mut finished = AgentTeam::new("team-symlink", "work");
    finished.status = TeamStatus::Completed;
    teams.store_team(finished.with_cwd(&link_str)).await;
    let case = tempfile::tempdir().unwrap();
    let file = case.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register(real_str.clone(), "Live".to_string())
        .await
        .unwrap();
    reg.set_team_manager(Arc::clone(&teams));
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}

/// Regression (#1439): an active team handle whose stored snapshot has no cwd
/// cannot be proven disjoint from the target, so it must fail closed instead of
/// silently bypassing the guard.
#[tokio::test]
async fn remove_fails_closed_on_active_team_without_cwd() {
    use crate::engine::team::manager::ActiveTeamHandle;
    use crate::engine::team::types::AgentTeam;
    use crate::engine::team::{CheckpointGate, TeamManager};

    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("projects.json");
    let reg = ProjectRegistry::new_with_path(file.clone());
    let project = reg
        .register("/workspace/live".to_string(), "Live".to_string())
        .await
        .unwrap();
    let teams = Arc::new(TeamManager::new());
    reg.set_team_manager(Arc::clone(&teams));

    teams
        .store_team(AgentTeam::new("team-no-cwd", "work"))
        .await;
    let (event_tx, _) = tokio::sync::broadcast::channel(1);
    let (abort_tx, _) = tokio::sync::watch::channel(false);
    let generation = teams
        .register_active(ActiveTeamHandle {
            team_id: "team-no-cwd".to_string(),
            event_tx,
            checkpoint_gate: CheckpointGate::new(false),
            abort_tx,
            generation: 0,
        })
        .await;

    let err = reg.remove(&project.id).await.unwrap_err();
    assert!(err.contains("active team run"), "{err}");
    assert_eq!(reg.list().await.len(), 1);

    teams
        .unregister_active_owned("team-no-cwd", generation)
        .await;
    assert_eq!(reg.remove(&project.id).await.unwrap().id, project.id);
    assert!(ProjectRegistry::new_with_path(file).list().await.is_empty());
}
