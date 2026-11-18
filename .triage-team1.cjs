const fs=require('fs');
// 1. budget.rs: live cost breach check
let t=fs.readFileSync('kervan-core/src/engine/team/budget.rs','utf8');
const eol=t.includes('\r\n')?'\r\n':'\n';
if(eol!=='\n')t=t.split(eol).join('\n');
function must(a,b){ if(!t.includes(a)){ console.error('MISS b: '+JSON.stringify(a.slice(0,70))); process.exitCode=1; return;} t=t.split(a).join(b); }
must([
'        let cents = self.spend_cents.load(Ordering::Relaxed);',
'        if let Some(max_cents) = self.max_cost_cents {',
'            if cents >= max_cents {',
'                return Some(format!("team cost budget reached: ${:.2} >= ${:.2}",',
'                    cents as f64 / 100.0,',
'                    max_cents as f64 / 100.0',
'                ));',
'            }',
'        }',
'        None',
'    }',
].join('\n'),
[
'        let cents = self.spend_cents.load(Ordering::Relaxed);',
'        if let Some(max_cents) = self.max_cost_cents {',
'            if cents >= max_cents {',
'                return Some(format!("team cost budget reached: ${:.2} >= ${:.2}",',
'                    cents as f64 / 100.0,',
'                    max_cents as f64 / 100.0',
'                ));',
'            }',
'        }',
'        None',
'    }',
'',
'    /// Live mid-run breach check (#450 finding 1): the recorded ledger plus',
'    /// the CALLING AGENT\'s not-yet-recorded per-turn spend (tokens AND',
'    /// cost). The old check passed only a token delta, so the default',
'    /// cost-only cap (per-agent token cap unset) had nothing to compare',
'    /// against and no agent could trip on cost while running — a team of N',
'    /// concurrent agents could overshoot the cap by up to N per-agent',
'    /// budgets before any spend landed.',
'    pub fn breach_reason_live(',
'        &self,',
'        pending_tokens: u64,',
'        pending_cost_usd: f64,',
'    ) -> Option<String> {',
'        let tokens = self.spend_tokens.load(Ordering::Relaxed) + pending_tokens;',
'        if let Some(max) = self.max_tokens {',
'            if tokens >= max {',
'                return Some(format!("team token budget reached: {tokens} >= {max} tokens"));',
'            }',
'        }',
'        let pending_cents = (pending_cost_usd * 100.0).round().max(0.0) as u64;',
'        let cents = self.spend_cents.load(Ordering::Relaxed) + pending_cents;',
'        if let Some(max_cents) = self.max_cost_cents {',
'            if cents >= max_cents {',
'                return Some(format!("team cost budget reached: ${:.2} >= ${:.2}",',
'                    cents as f64 / 100.0,',
'                    max_cents as f64 / 100.0',
'                ));',
'            }',
'        }',
'        None',
'    }',
].join('\n'));
if(eol!=='\n')t=t.split('\n').join(eol);
fs.writeFileSync('kervan-core/src/engine/team/budget.rs',t);
console.log('budget ok');

// 2. executor: live check at the turn boundary + TaskTool exclusion
let x=fs.readFileSync('kervan-core/src/engine/team/executor.rs','utf8');
if(eol!=='\n')x=x.split(eol).join('\n');
function mustX(a,b){ if(!x.includes(a)){ console.error('MISS x: '+JSON.stringify(a.slice(0,70))); process.exitCode=1; return;} x=x.split(a).join(b); }
mustX([
'pub const SUBAGENT_EXCLUDED_TOOLS: &[&str] = &[',
'    "TeamTool",',
'    "AgentTool",',
'    "ToolSearchTool",',
'    "MemoryTool",',
'    "Evolve",',
'];',
].join('\n'),
[
'pub const SUBAGENT_EXCLUDED_TOOLS: &[&str] = &[',
'    "TeamTool",',
'    "AgentTool",',
'    "ToolSearchTool",',
'    "MemoryTool",',
'    "Evolve",',
'    // #450 finding 4: a background task started by a team sub-agent lives',
'    // outside the team — it never calls the budget guard, is not aborted',
'    // with the team, is unbounded by the agent policy and missing from the',
'    // team rollup. Governance requires sub-agents not to start one.',
'    "TaskTool",',
'];',
].join('\n'));

mustX([
'                                if let Some(guard) = budget {',
'                                    if let Some(reason) = guard.breach_reason(',
'                                        turn_input_tokens + turn_output_tokens,',
'                                    ) {',
].join('\n'),
[
'                                if let Some(guard) = budget {',
'                                    // #450 finding 1: the LIVE cost delta',
'                                    // rides along so a cost-only cap is',
'                                    // enforced mid-run, not only at each',
'                                    // agent\'s terminal result.',
'                                    if let Some(reason) = guard.breach_reason_live(',
'                                        turn_input_tokens + turn_output_tokens,',
'                                        total_cost,',
'                                    ) {',
].join('\n'));
if(eol!=='\n')x=x.split('\n').join(eol);
fs.writeFileSync('kervan-core/src/engine/team/executor.rs',x);
console.log('executor ok');

// 3. team_tool: team cap from team config only
let tt=fs.readFileSync('kervan-core/src/tools/builtins/team_tool.rs','utf8');
if(eol!=='\n')tt=tt.split(eol).join('\n');
function mustT(a,b){ if(!tt.includes(a)){ console.error('MISS tt: '+JSON.stringify(a.slice(0,70))); process.exitCode=1; return;} tt=tt.split(a).join(b); }
mustT([
'        let budget_usd = self',
'            .kit',
'            .max_budget_usd',
'            .unwrap_or(self.config.max_total_budget_usd);',
].join('\n'),
[
'        // #450 finding 2: the team cap comes ONLY from the team budget',
'        // config. The old fallback chain imposed the daemon\'s per-session',
'        // engine ceiling as the TOTAL multi-agent cap (a daemon configured',
'        // with a small per-session budget silently shrank the team cap),',
'        // and a config reload could not reach a tool built earlier.',
'        let budget_usd = self.config.max_total_budget_usd;',
].join('\n'));
if(eol!=='\n')tt=tt.split('\n').join(eol);
fs.writeFileSync('kervan-core/src/tools/builtins/team_tool.rs',tt);
console.log('team_tool ok');
