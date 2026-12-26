// Shared-mode client RPC loop (split from shared_client/mod.rs).
#![allow(clippy::too_many_arguments)]
use super::*;

pub(crate) async fn handle_shared_client(
    conn: IpcConnection,
    shared: SharedState,
    mut session: Arc<SharedSession>,
    mut client_id: ClientId,
    broadcast_rx: tokio::sync::broadcast::Receiver<(EngineEvent, Option<ClientId>)>,
    mut work_cwd: PathBuf,
    mut session_id: String,
) -> (Arc<SharedSession>, ClientId, String, PathBuf) {
    let (mut reader, writer) = conn.into_split();

    let broadcasters = spawn_result_broadcasters(
        Arc::clone(&writer),
        Arc::clone(&session),
        client_id,
        broadcast_rx,
        &shared,
    );
    let mut broadcast_handle = broadcasters.broadcast_handle;
    let cron_broadcast_handle = broadcasters.cron_broadcast_handle;
    let wake_broadcast_handle = broadcasters.wake_broadcast_handle;
    let mut catalog_sub_handle: Option<tokio::task::JoinHandle<()>> = None;

    loop {
        if shared.should_exit.load(Ordering::Relaxed) {
            break;
        }

        let req = match read_request(&mut reader, &writer, &session_id, client_id, &work_cwd).await
        {
            ReadOutcome::Request(req) => req,
            ReadOutcome::Continue => continue,
            ReadOutcome::Break => break,
        };
        let id = req.id.clone();
        match parse_client_method(&req) {
            Ok(method) => {
                let flow = match method {
                    ClientMethod::SubmitMessage { .. }
                    | ClientMethod::Abort
                    | ClientMethod::Shutdown
                    | ClientMethod::UpdateSettings { .. }
                    | ClientMethod::PermissionResponse { .. }
                    | ClientMethod::Initialize { .. }
                    | ClientMethod::ListTools
                    | ClientMethod::ListMcpServers
                    | ClientMethod::McpRefresh { .. }
                    | ClientMethod::ListSkills
                    | ClientMethod::ListPlugins
                    | ClientMethod::GitStatus
                    | ClientMethod::GitDiff
                    | ClientMethod::Compact
                    | ClientMethod::ClearSession
                    | ClientMethod::SwitchModel { .. }
                    | ClientMethod::GitCommit { .. } => {
                        dispatch_core(
                            &shared,
                            &writer,
                            id,
                            method,
                            &mut session,
                            &mut session_id,
                            &mut work_cwd,
                            &mut client_id,
                        )
                        .await
                    }

                    ClientMethod::TaskCreate { .. }
                    | ClientMethod::TaskList
                    | ClientMethod::TaskStatus { .. }
                    | ClientMethod::TaskStop { .. }
                    | ClientMethod::MemoryList
                    | ClientMethod::MemoryAdd { .. }
                    | ClientMethod::MemoryDelete { .. }
                    | ClientMethod::MemoryClear
                    | ClientMethod::MemoryStats
                    | ClientMethod::MemoryReload
                    | ClientMethod::MemoryArchive { .. }
                    | ClientMethod::MemoryRestore { .. }
                    | ClientMethod::MemoryArchiveList
                    | ClientMethod::MemoryCleanup
                    | ClientMethod::MemoryProposals
                    | ClientMethod::MemoryProposalsApprove { .. }
                    | ClientMethod::MemoryProposalsReject { .. }
                    | ClientMethod::CronAdd { .. }
                    | ClientMethod::CronRemove { .. }
                    | ClientMethod::CronToggle { .. }
                    | ClientMethod::CronList
                    | ClientMethod::WakeAdd { .. }
                    | ClientMethod::WakeRemove { .. }
                    | ClientMethod::WakeToggle { .. }
                    | ClientMethod::WakeList
                    | ClientMethod::WakeStatus => {
                        dispatch_work(&shared, &writer, id, method, &mut work_cwd).await
                    }

                    ClientMethod::ProjectsList
                    | ClientMethod::ProjectsSwitch { .. }
                    | ClientMethod::ProjectsNew { .. }
                    | ClientMethod::ProjectsUpdateDesc { .. }
                    | ClientMethod::ProjectsRemove { .. }
                    | ClientMethod::ProjectsStatus { .. }
                    | ClientMethod::TalkTail { .. }
                    | ClientMethod::SearchHistory { .. }
                    | ClientMethod::DocUpload { .. }
                    | ClientMethod::Export { .. } => {
                        dispatch_projects(
                            &shared,
                            &writer,
                            id,
                            method,
                            &mut session,
                            &mut session_id,
                            &mut work_cwd,
                            &mut client_id,
                            &mut broadcast_handle,
                        )
                        .await
                    }

                    ClientMethod::SpecNew { .. }
                    | ClientMethod::SpecList
                    | ClientMethod::SpecShow { .. }
                    | ClientMethod::SpecStatus { .. }
                    | ClientMethod::SpecRun { .. }
                    | ClientMethod::SpecEdit { .. } => {
                        dispatch_spec(&shared, &writer, id, method, &mut work_cwd).await
                    }

                    ClientMethod::TeamSpawn { .. }
                    | ClientMethod::TeamList
                    | ClientMethod::TeamStatus { .. }
                    | ClientMethod::TeamResults { .. }
                    | ClientMethod::TeamAbort { .. }
                    | ClientMethod::TeamExecute { .. }
                    | ClientMethod::TeamSpawnAndRun { .. }
                    | ClientMethod::TeamPause { .. }
                    | ClientMethod::TeamResume { .. }
                    | ClientMethod::TeamInjectState { .. }
                    | ClientMethod::TeamSubscribe { .. } => {
                        dispatch_team(&shared, &writer, id, method, &mut work_cwd).await
                    }

                    ClientMethod::TemplateList
                    | ClientMethod::TemplateCreate { .. }
                    | ClientMethod::TemplateDelete { .. }
                    | ClientMethod::TemplateExport { .. }
                    | ClientMethod::TemplateImport { .. }
                    | ClientMethod::GitPrList
                    | ClientMethod::GitPrCreate { .. }
                    | ClientMethod::GitBranchList
                    | ClientMethod::GitConflictCheck
                    | ClientMethod::ModelList
                    | ClientMethod::ModelRoute { .. }
                    | ClientMethod::ModelBudget => {
                        dispatch_integrations(&shared, &writer, id, method, &mut work_cwd).await
                    }

                    ClientMethod::TelemetryStats { .. }
                    | ClientMethod::TelemetryTrends { .. }
                    | ClientMethod::TelemetryExport { .. }
                    | ClientMethod::TelemetryEvents(..)
                    | ClientMethod::TelemetrySetEnabled { .. }
                    | ClientMethod::PermissionStatus
                    | ClientMethod::PermissionGrant { .. }
                    | ClientMethod::PermissionRevoke { .. }
                    | ClientMethod::PermissionsInfo
                    | ClientMethod::PermissionsAddRule { .. }
                    | ClientMethod::PermissionsRemoveRule { .. }
                    | ClientMethod::PermissionsSetMode { .. }
                    | ClientMethod::PermissionsSetAutoAllow { .. }
                    | ClientMethod::PermissionsSetAskTimeout { .. }
                    | ClientMethod::PermissionsSetPersistGrants { .. }
                    | ClientMethod::TrustList
                    | ClientMethod::TrustAdd { .. }
                    | ClientMethod::TrustRevoke { .. }
                    | ClientMethod::EvolutionRateTrajectory { .. }
                    | ClientMethod::EvolutionCandidates { .. }
                    | ClientMethod::EvolutionStats
                    | ClientMethod::EvolutionExport { .. } => {
                        dispatch_admin(&shared, &writer, id, method, &mut session_id, &mut work_cwd)
                            .await
                    }

                    ClientMethod::SessionTokens
                    | ClientMethod::SessionCost
                    | ClientMethod::SessionInfo
                    | ClientMethod::SessionsList
                    | ClientMethod::Health
                    | ClientMethod::ConfigModel
                    | ClientMethod::ConfigShow
                    | ClientMethod::ConfigReload
                    | ClientMethod::ConfigSet { .. }
                    | ClientMethod::ToolHealth
                    | ClientMethod::CatalogList { .. }
                    | ClientMethod::CatalogGet { .. }
                    | ClientMethod::CatalogQuery { .. }
                    | ClientMethod::CatalogFreshness { .. }
                    | ClientMethod::CatalogWatch { .. }
                    | ClientMethod::CatalogCheckpoint { .. }
                    | ClientMethod::CatalogHistory { .. }
                    | ClientMethod::CatalogWhy { .. }
                    | ClientMethod::CatalogFleetStatus { .. }
                    | ClientMethod::CatalogSubscribe { .. }
                    | ClientMethod::CatalogUnsubscribe { .. } => {
                        dispatch_catalog(
                            &shared,
                            &writer,
                            id,
                            method,
                            &mut session,
                            &mut session_id,
                            &mut work_cwd,
                            &mut catalog_sub_handle,
                        )
                        .await
                    }

                    ClientMethod::UnifiedSearch { .. }
                    | ClientMethod::MailboxList
                    | ClientMethod::MailboxDetail { .. }
                    | ClientMethod::MailboxThread { .. }
                    | ClientMethod::MailboxHealth => {
                        dispatch_mesh(&shared, &writer, id, method, &mut work_cwd).await
                    }
                    m @ (ClientMethod::MeshStatus
                    | ClientMethod::MeshPeers { .. }
                    | ClientMethod::MeshPending
                    | ClientMethod::MeshScan { .. }
                    | ClientMethod::MeshPair { .. }
                    | ClientMethod::MeshApproveConsent { .. }
                    | ClientMethod::MeshRejectConsent { .. }
                    | ClientMethod::MeshBlock { .. }
                    | ClientMethod::MeshUnblock { .. }
                    | ClientMethod::MeshRemovePeer { .. }
                    | ClientMethod::MeshSetTier { .. }
                    | ClientMethod::MeshSetProjects { .. }) => {
                        dispatch_mesh(&shared, &writer, id, m, &mut work_cwd).await
                    }
                };
                match flow {
                    Some(ScmFlow::Break) => break,
                    Some(ScmFlow::Continue) => continue,
                    None => {}
                }
            }
            Err(e) => {
                send_parse_failure(&writer, id, &e).await;
            }
        }
    }

    // Cancel the broadcast receiver tasks
    broadcast_handle.abort();
    cron_broadcast_handle.abort();
    wake_broadcast_handle.abort();
    if let Some(h) = catalog_sub_handle {
        h.abort();
    }
    (session, client_id, session_id, work_cwd)
}
