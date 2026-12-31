//! Absorb tail plus the remote/local spawn branch of the #958
//! dispatch seam. This module holds `absorb_outcome` and
//! `absorb_sequence_outcome` (apply + emit + persist + shared-state
//! writes, in frozen per-mode order) and `dispatch_spawned_agent`
//! (the remote-vs-local branch, formerly open-coded in all three
//! mode loops). Pre-flight lives in [`super::dispatch`]; this module
//! never touches scheduler, wave, checkpoint or close decisions.

use super::dispatch::SpawnDispatch;
use super::{AgentTeam, SubAgent, TeamError, TeamExecutor, TeamModePreamble};
use crate::engine::team::budget::record_agent_spend;
use crate::engine::team::remote_dispatch::{execute_remote_subagent_task, RemoteSubagentTask};

type AgentResult = crate::engine::team::policy::AgentResult;

// ── absorb (apply + tail) ────────────────────────────────────────────────

/// Absorbed outcome facts the call site still needs for its frozen
/// bookkeeping (DAG scheduler complete/fail + dependent sweep runs
/// between apply and emit — see [`TeamExecutor::absorb_outcome`]).
pub(super) struct AbsorbOutcome {
    pub(super) success: bool,
    pub(super) tokens: u64,
    pub(super) duration_ms: u64,
    /// Text from `apply_agent_outcome` (success only; sequence clears
    /// it when the per-agent harvest fails).
    pub(super) text: Option<String>,
    /// DAG precompute from the raw result, before apply consumes it
    /// (`Ok(fail)` ⇒ `error`, `Err(e)` ⇒ `e.message`). `None` for
    /// parallel/sequence (they never read it).
    pub(super) failure_reason: Option<String>,
}

/// Absorb strategy (frozen table, plan §4b). Sequence is NOT an arm:
/// its loop holds `&mut agent` from `iter_mut()`, so it gets the
/// by-reference [`TeamExecutor::absorb_sequence_outcome`] instead of
/// a `&mut AgentTeam` arm — same frozen tail, honest borrow shape.
pub(super) enum AbsorbStrategy {
    /// Index routing (duplicate-id safe) → emit → persist →
    /// shared `agent_{id}_complete = true` (always).
    Parallel { idx: usize },
    /// Apply only; the call site runs scheduler + shared-state
    /// bookkeeping, then emit + persist, in frozen order.
    Dag,
}

impl TeamExecutor {
    /// Apply one finished agent's outcome (#958).
    ///
    /// - Parallel: `apply_outcome_at_index(commit=true)` → emit →
    ///   `persist_team_snapshot` → shared `agent_{id}_complete`.
    /// - DAG: failure_reason precompute → `apply_agent_outcome`
    ///   (or `(false,0,0,None)` on missing agent) → return facts.
    ///   Scheduler complete/fail + `agent_{id}_result` write + the
    ///   pending-sweep stay at the call site between apply and
    ///   emit; emit + `persist_team_snapshot` follow there.
    ///
    /// The JoinErr arm (`Err(_) ⇒ any_failed`, no emit/persist)
    /// stays at call sites; absorb only ever sees `Ok` payloads.
    pub(super) async fn absorb_outcome(
        &self,
        pre: &TeamModePreamble,
        team: &mut AgentTeam,
        strategy: AbsorbStrategy,
        agent_id: &str,
        result: Result<AgentResult, TeamError>,
    ) -> AbsorbOutcome {
        match strategy {
            AbsorbStrategy::Parallel { idx } => {
                let (success, tokens, duration) = self
                    .apply_outcome_at_index(
                        &pre.cwd,
                        team,
                        &pre.team_id,
                        idx,
                        result,
                        pre.git_author.as_ref(),
                        true,
                    )
                    .await;
                self.emit_agent_completed(&team.id, agent_id, success, tokens, duration);
                self.persist_team_snapshot(team).await;
                pre.shared_state.write().await.set(
                    format!("agent_{agent_id}_complete"),
                    serde_json::json!(true),
                );
                AbsorbOutcome {
                    success,
                    tokens,
                    duration_ms: duration,
                    text: None,
                    failure_reason: None,
                }
            }
            AbsorbStrategy::Dag => {
                let failure_reason = match &result {
                    Ok(r) if !r.success => r.error.clone(),
                    Err(e) => Some(e.message.clone()),
                    _ => None,
                };
                let (success, tokens, duration, text) =
                    if let Some(agent) = team.get_agent_mut(agent_id) {
                        self.apply_agent_outcome(
                            &pre.cwd,
                            &pre.team_id,
                            agent,
                            result,
                            pre.git_author.as_ref(),
                            true,
                        )
                        .await
                    } else {
                        (false, 0, 0, None)
                    };
                // #1545: output validation can fail an otherwise-successful
                // result inside apply, where the precompute above saw no
                // failure — surface the agent's recorded error so the DAG
                // node fails with the real reason.
                let failure_reason = if failure_reason.is_none() && !success {
                    team.get_agent(agent_id).and_then(|a| a.error.clone())
                } else {
                    failure_reason
                };
                AbsorbOutcome {
                    success,
                    tokens,
                    duration_ms: duration,
                    text,
                    failure_reason,
                }
            }
        }
    }

    /// Sequence absorb (#958): by-reference twin of `absorb_outcome`
    /// for the loop's `&mut agent` borrow. Frozen order: apply
    /// (`commit=is_isolated`) → shared `agent_{id}_result`
    /// (text-only) → per-agent `merge_one_agent_worktree` harvest
    /// (adversarial review of #641: merge immediately, before the
    /// next agent's worktree branches from HEAD — chaining
    /// contract) → emit → `persist_agent_snapshot`. A failed harvest
    /// downgrades `success` and clears `text`, so the caller drops
    /// the chain and marks the wave failed.
    pub(super) async fn absorb_sequence_outcome(
        &self,
        pre: &TeamModePreamble,
        agent: &mut SubAgent,
        wave_idx: usize,
        result: Result<AgentResult, TeamError>,
        auto_merge: bool,
    ) -> AbsorbOutcome {
        let (mut success, tokens, duration, mut text) = self
            .apply_agent_outcome(
                &pre.cwd,
                &pre.team_id,
                agent,
                result,
                pre.git_author.as_ref(),
                pre.is_isolated,
            )
            .await;
        if let Some(ref t) = text {
            pre.shared_state
                .write()
                .await
                .set(format!("agent_{}_result", agent.id), serde_json::json!(t));
        }
        if pre.is_isolated && auto_merge {
            if let Some(ref target) = pre.target_branch {
                if self
                    .merge_one_agent_worktree(
                        agent,
                        &pre.team_id,
                        &pre.cwd,
                        target,
                        pre.merge_strategy,
                        pre.git_author.as_ref(),
                        None,
                    )
                    .await
                {
                    success = false;
                    text = None;
                }
            }
        }
        self.emit_agent_completed(&pre.team_id, &agent.id, success, tokens, duration);
        self.persist_agent_snapshot(&pre.team_id, wave_idx, agent)
            .await;
        AbsorbOutcome {
            success,
            tokens,
            duration_ms: duration,
            text,
            failure_reason: None,
        }
    }
}

// ── Verbatim move of `dispatch_spawned_agent` ────────────────────────────

impl TeamExecutor {
    /// Dispatch one spawned agent remotely or locally (#958): the
    /// remote-vs-local branch previously open-coded in all three mode
    /// loops (parallel/sequence/DAG) now lives here once — remote
    /// dispatch records spend, local execution runs the single-agent
    /// loop. `remote_cwd` is passed precomputed because the sequence
    /// mode intentionally reports the team cwd remotely while running
    /// locally in the per-agent cwd.
    pub(super) async fn dispatch_spawned_agent(p: SpawnDispatch) -> Result<AgentResult, TeamError> {
        if let Some(peer) = p.remote_target {
            let res = match p.agent {
                Some(agent) => {
                    execute_remote_subagent_task(
                        p.remote_dispatcher,
                        p.mesh_peers,
                        p.mesh_server,
                        RemoteSubagentTask {
                            peer,
                            agent,
                            prompt: p.prompt,
                            role: p.role,
                            team_task: p.team_task,
                            session_id: p.session_id,
                            team_id: p.team_id,
                            model: p.model,
                            cwd: p.remote_cwd,
                            project_slug: p.project_slug,
                            isolate_worktrees: p.isolate_worktrees,
                            base_ref: p.base_ref,
                            target_branch: p.target_branch,
                            policy: Some(p.policy),
                            deliverables: p.deliverables,
                            catalog: p.catalog,
                            trust_scope: p.trust_scope,
                        },
                        p.abort_rx,
                    )
                    .await
                }
                None => Err(TeamError::with_agent(
                    "missing_agent",
                    &p.agent_id,
                    "Agent not found in team",
                )),
            };
            record_agent_spend(&p.budget, &res);
            res
        } else {
            Self::execute_single_agent(
                p.api_client,
                p.tools,
                p.cwd,
                p.model,
                p.prompt,
                p.abort_rx,
                Some(p.policy),
                p.agent_id,
                p.kit,
                p.role,
                p.team_task,
                Some(p.session_id),
                Some(p.team_id),
                p.event_tx,
                Some(&p.budget),
                crate::tools::trait_def::ExecutionLocality::Local,
                None,
            )
            .await
        }
    }
}
