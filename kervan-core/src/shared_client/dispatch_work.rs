// Task, memory, cron and wake RPC handlers (split from shared_client/mod.rs dispatch loop).
use super::*;

pub(crate) async fn dispatch_work(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    method: ClientMethod,
    work_cwd: &mut PathBuf,
) -> Option<ScmFlow> {
    match method {
        ClientMethod::TaskCreate {
            description,
            prompt,
        } => {
            scm_task_create(shared, work_cwd, writer, id, description, prompt).await;
        }
        ClientMethod::TaskList => {
            scm_task_list(shared, writer, id).await;
        }
        ClientMethod::TaskStatus { task_id } => {
            scm_task_status(shared, writer, id, task_id).await;
        }
        ClientMethod::TaskStop { task_id } => {
            scm_task_stop(shared, writer, id, task_id).await;
        }
        ClientMethod::MemoryList => {
            scm_memory_list(shared, work_cwd, writer, id).await;
        }
        ClientMethod::MemoryAdd {
            content,
            category,
            topic_key,
        } => {
            scm_memory_add(shared, work_cwd, writer, id, content, category, topic_key).await;
        }
        ClientMethod::MemoryDelete { id: mem_id } => {
            scm_memory_delete(shared, work_cwd, writer, id, mem_id).await;
        }
        ClientMethod::MemoryClear => {
            scm_memory_clear(shared, work_cwd, writer, id).await;
        }
        ClientMethod::MemoryStats => {
            scm_memory_stats(shared, work_cwd, writer, id).await;
        }
        ClientMethod::MemoryReload => {
            scm_memory_reload(shared, writer, id).await;
        }
        ClientMethod::MemoryArchive { id: mem_id } => {
            scm_memory_archive(shared, work_cwd, writer, id, mem_id).await;
        }
        ClientMethod::MemoryRestore { id: mem_id } => {
            scm_memory_restore(shared, work_cwd, writer, id, mem_id).await;
        }
        ClientMethod::MemoryArchiveList => {
            scm_memory_archive_list(shared, writer, id).await;
        }
        ClientMethod::MemoryCleanup => {
            scm_memory_cleanup(shared, writer, id).await;
        }
        ClientMethod::MemoryProposals => {
            memory_proposals::scm_memory_proposals(shared, writer, id).await;
        }
        ClientMethod::MemoryProposalsApprove { id: proposal_id } => {
            memory_proposals::scm_memory_proposals_approve(shared, writer, id, proposal_id).await;
        }
        ClientMethod::MemoryProposalsReject { id: proposal_id } => {
            memory_proposals::scm_memory_proposals_reject(shared, writer, id, proposal_id).await;
        }
        ClientMethod::CronAdd {
            name,
            prompt,
            schedule,
            cwd,
        } => {
            scm_cron_add(shared, writer, id, name, prompt, schedule, cwd).await;
        }
        ClientMethod::CronRemove { id: job_id } => {
            scm_cron_remove(shared, writer, id, job_id).await;
        }
        ClientMethod::CronToggle { id: job_id } => {
            scm_cron_toggle(shared, writer, id, job_id).await;
        }
        ClientMethod::CronList => {
            scm_cron_list(shared, writer, id).await;
        }
        ClientMethod::WakeAdd {
            name,
            event_pattern,
            prompt,
            cwd,
            min_interval_secs,
            dedup_window_secs,
            quiet_hours,
        } => {
            scm_wake_add(
                shared,
                writer,
                id,
                name,
                event_pattern,
                prompt,
                cwd,
                min_interval_secs,
                dedup_window_secs,
                quiet_hours,
            )
            .await;
        }
        ClientMethod::WakeRemove { id: sub_id } => {
            scm_wake_remove(shared, writer, id, sub_id).await;
        }
        ClientMethod::WakeToggle { id: sub_id } => {
            scm_wake_toggle(shared, writer, id, sub_id).await;
        }
        ClientMethod::WakeList => {
            scm_wake_list(shared, writer, id).await;
        }
        ClientMethod::WakeStatus => {
            scm_wake_status(shared, writer, id).await;
        }
        _ => {}
    }
    None
}
