//! Live stream cockpit ASCII renderer and spinner formatting.

use crate::engine::team::events::TeamEvent;

pub const SPINNERS: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

pub struct CockpitRenderer {
    pub team_id: Option<String>,
    spinner_idx: usize,
}

impl Default for CockpitRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl CockpitRenderer {
    pub fn new() -> Self {
        Self {
            team_id: None,
            spinner_idx: 0,
        }
    }

    pub fn next_spinner(&mut self) -> &'static str {
        let s = SPINNERS[self.spinner_idx % SPINNERS.len()];
        self.spinner_idx = (self.spinner_idx + 1) % SPINNERS.len();
        s
    }

    pub fn render_event(&mut self, event: &TeamEvent) {
        match event {
            TeamEvent::Started {
                team_id,
                mode,
                agent_count,
                wave_count,
            } => {
                self.team_id = Some(team_id.clone());
                println!("╔══════════════════════════════════════════════════════════════╗");
                println!("║  🚀 Kervan Team Cockpit: {} ({})", team_id, mode);
                println!("║  Agents: {} | Total Waves: {}", agent_count, wave_count);
                println!("╚══════════════════════════════════════════════════════════════╝\n");
            }
            TeamEvent::WaveStarted {
                wave_index,
                agent_ids,
                ..
            } => {
                let spin = self.next_spinner();
                println!(
                    "🌊 Wave {} started {} [{}]",
                    wave_index,
                    spin,
                    agent_ids.join(", ")
                );
            }
            TeamEvent::AgentProgress {
                agent_id,
                status,
                current_tool,
                turns,
                ..
            } => {
                let spin = self.next_spinner();
                let tool_str = current_tool
                    .as_deref()
                    .map(|t| format!(" | tool: {}", t))
                    .unwrap_or_default();
                println!(
                    "  ├─ [{}] {} {} (turn {}{})",
                    agent_id, spin, status, turns, tool_str
                );
            }
            TeamEvent::AgentCompleted {
                agent_id,
                success,
                tokens,
                duration_ms,
                ..
            } => {
                let badge = if *success { "✅ Done" } else { "❌ Failed" };
                println!(
                    "  ├─ [{}] {} ({} tokens, {}ms)",
                    agent_id, badge, tokens, duration_ms
                );
            }
            TeamEvent::WavePaused {
                wave_index, prompt, ..
            } => {
                println!("\n⏸️  Wave {} completed. Paused for review.", wave_index);
                if let Some(p) = prompt {
                    println!("   Review prompt: {}", p);
                }
            }
            TeamEvent::WaveCompleted {
                wave_index,
                duration_ms,
                ..
            } => {
                println!("🏁 Wave {} finished ({}ms)\n", wave_index, duration_ms);
            }
            TeamEvent::ArtifactSaved {
                agent_id,
                path,
                bytes,
                ..
            } => {
                println!(
                    "  └─ 📦 Artifact saved [{}]: {} ({} bytes)",
                    agent_id, path, bytes
                );
            }
            TeamEvent::ArtifactConflict {
                agent_id,
                path,
                expected_version,
                actual_version,
                policy,
                ..
            } => {
                println!(
                    "  └─ ⚠️  Artifact conflict [{}]: {} (policy: {}, expected: {:?}, actual: {:?})",
                    agent_id, path, policy, expected_version, actual_version
                );
            }
            TeamEvent::Error {
                agent_id, error, ..
            } => {
                let who = agent_id.as_deref().unwrap_or("team");
                println!("  └─ ❌ Error [{}]: {}", who, error);
            }
            TeamEvent::Completed {
                success,
                total_tokens,
                total_cost_usd,
                summary,
                ..
            } => {
                let badge = if *success {
                    "✅ Succeeded"
                } else {
                    "❌ Failed"
                };
                println!("\n══════════════════════════════════════════════════════════════");
                println!("🎉 Team Execution: {}", badge);
                println!("   Total Tokens:  {}", total_tokens);
                println!("   Total Cost:    ${:.4}", total_cost_usd);
                if let Some(sum) = summary {
                    println!("   Summary:       {}", sum);
                }
                println!("══════════════════════════════════════════════════════════════\n");
            }
        }
    }

    pub fn render_summary(&self, success: bool, tokens: u64, cost: f64, duration_ms: u64) {
        let badge = if success {
            "✅ Succeeded"
        } else {
            "❌ Failed"
        };
        println!("\n══════════════════════════════════════════════════════════════");
        println!("🎉 Team Execution: {} ({}ms)", badge, duration_ms);
        println!("   Total Tokens:  {}", tokens);
        println!("   Total Cost:    ${:.4}", cost);
        println!("══════════════════════════════════════════════════════════════\n");
    }
}
