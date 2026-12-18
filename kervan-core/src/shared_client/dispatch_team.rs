// Team management RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_team(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        // ── Team Management RPC ──
        ClientMethod::TeamSpawn {
            count,
            mode,
            task,
            policy,
            project,
        } => {
            match scm_team_spawn(
                shared, work_cwd, writer, id, count, mode, task, policy, project,
            )
            .await
            {
                ScmFlow::Break => return Some(ScmFlow::Break),
                ScmFlow::Continue => return Some(ScmFlow::Continue),
            }
        }
        ClientMethod::TeamList => {
            scm_team_list(shared, writer, id).await;
        }
        ClientMethod::TeamStatus { team_id } => {
            scm_team_status(shared, writer, id, team_id).await;
        }
        ClientMethod::TeamResults { team_id } => {
            scm_team_results(shared, writer, id, team_id).await;
        }
        ClientMethod::TeamAbort { team_id } => {
            scm_team_abort(shared, writer, id, team_id).await;
        }
        ClientMethod::TeamExecute { team_id } => {
            scm_team_execute(shared, work_cwd, writer, id, team_id).await;
        }
        ClientMethod::TeamSpawnAndRun {
            count,
            mode,
            task,
            policy,
            step_by_step,
            team,
            project,
        } => {
            match scm_team_spawn_and_run(
                shared,
                work_cwd,
                writer,
                id,
                count,
                mode,
                task,
                policy,
                step_by_step,
                team,
                project,
            )
            .await
            {
                ScmFlow::Break => return Some(ScmFlow::Break),
                ScmFlow::Continue => return Some(ScmFlow::Continue),
            }
        }
        ClientMethod::TeamPause { team_id } => {
            scm_team_pause(shared, writer, id, team_id).await;
        }
        ClientMethod::TeamResume {
            team_id,
            injected_state,
        } => {
            scm_team_resume(shared, writer, id, team_id, injected_state).await;
        }
        ClientMethod::TeamInjectState { team_id, state } => {
            scm_team_inject_state(shared, writer, id, team_id, state).await;
        }
        ClientMethod::TeamSubscribe { team_id } => {
            scm_team_subscribe(shared, writer, id, team_id).await;
        }

        _ => {}
    }
    None
}
