// Template, git-integration and model-router RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_integrations(
    _shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        // ── Template Engine handlers ──
        ClientMethod::TemplateList => {
            scm_template_list(writer, id).await;
        }
        ClientMethod::TemplateCreate { json } => {
            scm_template_create(writer, id, json).await;
        }
        ClientMethod::TemplateDelete { name } => {
            scm_template_delete(writer, id, name).await;
        }
        ClientMethod::TemplateExport { name } => {
            scm_template_export(writer, id, name).await;
        }
        ClientMethod::TemplateImport { url } => {
            scm_template_import(writer, id, url).await;
        }

        // ── Git Integration handlers ──
        // #456 finding 1: every git/GitHub operation runs in
        // the SESSION workspace (work_cwd), never the daemon
        // process cwd — a client attached to an approved
        // workspace must not be able to open a PR against a
        // different repository than the one it was
        // authorized for.
        ClientMethod::GitPrList => {
            scm_git_pr_list(work_cwd, writer, id).await;
        }
        ClientMethod::GitPrCreate {
            title,
            body,
            base,
            head,
        } => {
            // #456 finding 1: the head field is plumbed
            // through instead of being silently discarded.
            scm_git_pr_create(work_cwd, writer, id, title, body, base, head).await;
        }
        ClientMethod::GitBranchList => {
            scm_git_branch_list(work_cwd, writer, id).await;
        }
        ClientMethod::GitConflictCheck => {
            scm_git_conflict_check(work_cwd, writer, id).await;
        }

        // ── Model Router handlers ──
        ClientMethod::ModelList => {
            scm_model_list(writer, id).await;
        }
        ClientMethod::ModelRoute { task } => {
            scm_model_route(writer, id, task).await;
        }
        ClientMethod::ModelBudget => {
            scm_model_budget(writer, id).await;
        }
        _ => {}
    }
    None
}
