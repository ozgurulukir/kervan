//! Team lifecycle and streaming events.
//!
//! This module defines events emitted during team execution across waves and
//! agents, suitable for streaming over IPC to connected clients.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// An event emitted during team execution.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TeamEvent {
    /// Team execution has started.
    Started {
        team_id: String,
        mode: String,
        agent_count: usize,
        wave_count: usize,
    },
    /// A new execution wave has started.
    WaveStarted {
        team_id: String,
        wave_index: usize,
        agent_ids: Vec<String>,
    },
    /// A sub-agent made progress or reported turn/tool activity.
    AgentProgress {
        team_id: String,
        agent_id: String,
        status: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        current_tool: Option<String>,
        turns: u32,
    },
    /// A sub-agent has completed execution.
    AgentCompleted {
        team_id: String,
        agent_id: String,
        success: bool,
        tokens: u64,
        duration_ms: u64,
    },
    /// Execution paused at a wave checkpoint (interactive / step-by-step).
    WavePaused {
        team_id: String,
        wave_index: usize,
        intermediate_state: Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prompt: Option<String>,
    },
    /// A wave has finished executing all its agents.
    WaveCompleted {
        team_id: String,
        wave_index: usize,
        duration_ms: u64,
    },
    /// An artifact produced by an agent was persisted to disk.
    ArtifactSaved {
        team_id: String,
        agent_id: String,
        path: String,
        bytes: usize,
    },
    /// An artifact conflict occurred during deliverable persistence.
    ArtifactConflict {
        team_id: String,
        agent_id: String,
        stream_id: String,
        expected_version: Option<i64>,
        actual_version: Option<i64>,
        path: String,
        policy: String,
    },
    /// An error occurred during team or agent execution.
    Error {
        team_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        error: String,
    },
    /// Entire team execution has finished.
    Completed {
        team_id: String,
        success: bool,
        total_tokens: u64,
        total_cost_usd: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        summary: Option<String>,
    },
}

impl TeamEvent {
    /// Return the JSON-RPC notification method name for this event.
    pub fn method_name(&self) -> &'static str {
        match self {
            TeamEvent::Started { .. } => "team/started",
            TeamEvent::WaveStarted { .. } => "team/wave_started",
            TeamEvent::AgentProgress { .. } => "team/agent_progress",
            TeamEvent::AgentCompleted { .. } => "team/agent_completed",
            TeamEvent::WavePaused { .. } => "team/wave_paused",
            TeamEvent::WaveCompleted { .. } => "team/wave_completed",
            TeamEvent::ArtifactSaved { .. } => "team/artifact_saved",
            TeamEvent::ArtifactConflict { .. } => "team/artifact_conflict",
            TeamEvent::Error { .. } => "team/error",
            TeamEvent::Completed { .. } => "team/completed",
        }
    }

    /// Serialize event data to params Value for JSON-RPC notification.
    pub fn to_params(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn test_team_event_serialization_and_methods() {
        let ev_start = TeamEvent::Started {
            team_id: "t1".into(),
            mode: "parallel".into(),
            agent_count: 3,
            wave_count: 1,
        };
        assert_eq!(ev_start.method_name(), "team/started");
        let v = ev_start.to_params();
        assert_eq!(v["type"], "started");
        assert_eq!(v["team_id"], "t1");
        assert_eq!(v["agent_count"], 3);

        let ev_paused = TeamEvent::WavePaused {
            team_id: "t1".into(),
            wave_index: 0,
            intermediate_state: json!({"step1": "done"}),
            prompt: Some("Continue?".into()),
        };
        assert_eq!(ev_paused.method_name(), "team/wave_paused");
        let v = ev_paused.to_params();
        assert_eq!(v["type"], "wave_paused");
        assert_eq!(v["wave_index"], 0);
        assert_eq!(v["intermediate_state"]["step1"], "done");

        let ev_artifact = TeamEvent::ArtifactSaved {
            team_id: "t1".into(),
            agent_id: "final-doc".into(),
            path: "docs/report.html".into(),
            bytes: 1024,
        };
        assert_eq!(ev_artifact.method_name(), "team/artifact_saved");
        let v = ev_artifact.to_params();
        assert_eq!(v["type"], "artifact_saved");
        assert_eq!(v["agent_id"], "final-doc");
        assert_eq!(v["path"], "docs/report.html");
        assert_eq!(v["bytes"], 1024);

        let ev_conflict = TeamEvent::ArtifactConflict {
            team_id: "t1".into(),
            agent_id: "worker-b".into(),
            stream_id: "deliverable/proj/out.md".into(),
            expected_version: Some(1),
            actual_version: Some(2),
            path: "docs/out-worker-b.md".into(),
            policy: "keep_both".into(),
        };
        assert_eq!(ev_conflict.method_name(), "team/artifact_conflict");
        let v = ev_conflict.to_params();
        assert_eq!(v["type"], "artifact_conflict");
        assert_eq!(v["actual_version"], 2);

        let ev_err = TeamEvent::Error {
            team_id: "t1".into(),
            agent_id: Some("worker-c".into()),
            error: "Failed to persist artifact".into(),
        };
        assert_eq!(ev_err.method_name(), "team/error");
        let v = ev_err.to_params();
        assert_eq!(v["type"], "error");
        assert_eq!(v["error"], "Failed to persist artifact");
    }
}
