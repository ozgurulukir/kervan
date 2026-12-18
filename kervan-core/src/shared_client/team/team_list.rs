// Team listing / status / results RPC handlers (split from team.rs).
use super::*;

pub(crate) async fn scm_team_list(shared: &SharedState, writer: WriterRef<'_>, id: RequestId) {
    // Display listing: derives `running` from live handles (stored snapshots
    // can lag) and orders most-recent-first, so a surface that picks the
    // first entry shows the live/newest team, not an arbitrary one (#1086).
    let teams = shared.team_executor.list_teams_with_live_status().await;
    let count = teams.len();
    let mut conn_guard = writer.lock().await;
    super::log_send(
        conn_guard
            .send_response(
                id,
                serde_json::json!({
                    "teams": teams,
                    "count": count
                }),
            )
            .await,
    );
}

pub(crate) async fn scm_team_status(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_team(&team_id).await {
        Some(team) => {
            let summary = team.summary();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team": team,
                            "summary": summary
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}

pub(crate) async fn scm_team_results(
    shared: &SharedState,
    writer: WriterRef<'_>,
    id: RequestId,
    team_id: String,
) {
    match shared.team_executor.get_team(&team_id).await {
        Some(team) => {
            let results = team.collect_results();
            let agents: Vec<serde_json::Value> = team
                .agents
                .iter()
                .map(|a| {
                    serde_json::json!({
                        "id": a.id,
                        "status": a.status.to_string(),
                        "result": a.result,
                        "error": a.error,
                        "tokens_used": a.tokens_used,
                        "cost_usd": a.cost_usd,
                    })
                })
                .collect();
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_response(
                        id,
                        serde_json::json!({
                            "team_id": team_id,
                            "status": team.status.to_string(),
                            "results": results,
                            "agents": agents,
                            "total_tokens": team.total_tokens,
                            "total_cost_usd": team.total_cost_usd,
                        }),
                    )
                    .await,
            );
        }
        None => {
            let mut conn_guard = writer.lock().await;
            super::log_send(
                conn_guard
                    .send_error(
                        Some(id),
                        JSONRPC_APP_ERROR,
                        format!("Team not found: {}", team_id),
                    )
                    .await,
            );
        }
    }
}
