// Spec-driven development RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_spec(
    _shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        // ── Spec-Driven Development RPC ──
        ClientMethod::SpecNew {
            feature_name,
            workflow,
            spec_type,
        } => {
            scm_spec_new(work_cwd, writer, id, feature_name, workflow, spec_type).await;
        }
        ClientMethod::SpecList => {
            scm_spec_list(work_cwd, writer, id).await;
        }
        ClientMethod::SpecShow { feature_name } => {
            scm_spec_show(work_cwd, writer, id, feature_name).await;
        }
        ClientMethod::SpecStatus { feature_name } => {
            scm_spec_status(work_cwd, writer, id, feature_name).await;
        }
        ClientMethod::SpecRun {
            feature_name,
            task_id,
        } => match scm_spec_run(work_cwd, writer, id, feature_name, task_id).await {
            ScmFlow::Break => return Some(ScmFlow::Break),
            ScmFlow::Continue => return Some(ScmFlow::Continue),
        },
        ClientMethod::SpecEdit {
            feature_name,
            phase,
        } => {
            scm_spec_edit(work_cwd, writer, id, feature_name, phase).await;
        }

        _ => {}
    }
    None
}
