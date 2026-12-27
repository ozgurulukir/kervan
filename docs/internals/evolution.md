# Evolution Mechanism

[Home](../../README.md) > [internals](./README.md) > **Evolution Mechanism**

## Contents

- [File Layout](#file-layout)
- [Key Thresholds](#key-thresholds)
- [Evolution Lifecycle](#evolution-lifecycle)
- [Full Evolution Loop](#full-evolution-loop)

## 3. 🔄 Evolution Mechanism

The experimental self-evolution engine records interaction data and can create or improve reusable skill candidates.

### File Layout

```
~/.kervan/evolution/
├── trajectories.jsonl          # Every interaction record (append-only)
├── session_summaries.jsonl     # Structured summary per session close
├── skill_stats.json            # Per-skill usage tracking
├── pending_review.json         # Cross-session review → next session's prompt
├── pending_eval.json           # Self-evaluation nudge (one-shot, consumed)
└── candidates/
    └── {skill-name}.json       # Auto-extracted skill candidates
```

### Key Thresholds

| Constant                   | Value        | Purpose                                                      |
| -------------------------- | ------------ | ------------------------------------------------------------ |
| `SKILL_CREATION_THRESHOLD` | 3 tool calls | Min complexity to auto-extract a skill candidate             |
| `SELF_EVAL_INTERVAL`       | 15 tasks     | Trigger self-evaluation nudge                                |
| Review trigger             | ≥ 2 turns    | Only generate `pending_review.json` if session had ≥ 2 turns |
| Candidate name max         | 60 chars     | Slugified from user prompt                                   |
| Topic truncation           | 200 chars    | Per topic in session summary                                 |

`/rate <good|bad|neutral>` (`evolution.rateTrajectory`, #1052) stamps the rating on the most recent trajectory **of the caller's session** — an explicit `session_id` param wins, otherwise the daemon scopes to the connection's session — and returns the rated trajectory's id and timestamp so every surface names what was rated. A scoped miss (nothing completed in that session yet), an empty store, or a store read/write failure is a typed RPC error, never a success reply: the operator's feedback is never silently discarded or attached to another surface's turn. The reply also names the pending candidate the rated trajectory produced (candidates record their `source_trajectory_id` at extraction) and the pending count. `/evolution candidates [--limit N]` (`evolution.candidates`, #1053) lists pending candidates newest-first, each joined with its source trajectory's rating — the operator surface for the candidate store (cap 200, oldest swept); gateways expose the same list via the canonical `/evolution` command. Skill scoring (`evaluate_skill`) carries no user-rating factor: trajectories record no per-skill attribution to compute one from, so the never-assigned `avg_rating` field was removed (#1053) — ratings feed the training export (chosen/rejected), which is their real consumer. Downgrade note (#1071): a pre-#1053 binary reading a `skill_stats.json` written by a newer daemon (no `avg_rating` field) fails to parse it and resets skill stats to empty — upgrade the daemon rather than downgrading past a stats file it wrote.

### Evolution Lifecycle

**During interaction** (`record_trajectory`):

```
Every user interaction
    ├── Append trajectory to trajectories.jsonl
    ├── IF memory.experience_distillation AND terminal outcome (Completed | Error):
    │     → Fire-and-forget, single-flight Experience distillation
    │       → one cheap-model Title/Description/Content call
    │       → Experience memory entry (source=evolution:<id>, topic=exp:<hash>)
    ├── Increment task_count
    ├── IF tool_count ≥ 3 AND outcome = Completed:
    │     → Auto-extract SkillCandidate → save to candidates/{name}.json
    └── Every 15 tasks → write pending_eval.json (one-shot nudge)
```

**Experience distillation (#1364):** on by default
(`memory.experience_distillation: true`; set `false` to opt out). When on,
`engine/evolution/distill.rs` distills terminal trajectories into `Experience`
memory entries via one cheap-model call behind a single-flight gate, never
blocking trajectory recording. The lesson passes `validate_memory_content` and
is written under `topic_key="exp:<sha256(normalized title)>"` with
`source="evolution:<trajectory_id>"` and `importance=0.7`, so re-distilling the
same lesson no-ops and a revised lesson supersedes under
the default `memory.write_policy=assist` with `memory.temporal_enabled` on. See
[Memory Mechanism](memory.md#experience-distillation-from-trajectories-engineevolutiondistillrs-1364).

**Session close** (`on_session_close`) — pure Rust, no LLM call:

```
Last client disconnects
    ├── Extract from message history:
    │     user_topics, tool_usage frequency, errors, skills_used
    ├── Write session_summaries.jsonl
    └── IF turn_count ≥ 2:
          Write pending_review.json (for next session's system prompt)
```

**System prompt injection** (`build_prompt_fragment`):

```
Start of new session
    ├── Check pending_review.json from previous session
    │     → Generate "Last Session Review" with self-improvement nudges
    ├── Check pending_eval.json
    │     → Generate "Self-Evaluation Nudge"
    ├── List pending skill candidates
    └── All injected into append_system_prompt → system prompt layer 5
```

**Skill promotion** (`promote_skill`):

```
Candidate approved → Move from candidates/ to ~/.kervan/skills/{name}.md
                     Remove candidate file
                     Skill loaded in all future sessions
```

**Training export** (`export_training_data`):

```
Read all trajectories → Create preference pairs
    Each pair: { prompt, response, rating: chosen/rejected/neutral }
    Output: ~/.kervan/evolution/training_export.jsonl
    Can be adapted for DPO/RLHF fine-tuning
```

The RPC form (`evolution.export { path }`, #1192) resolves a relative path against the session cwd and accepts it only when the canonical target stays inside that cwd or the resolved state root. Symlinks along the path, `..` traversal outside those roots, and empty/NUL paths are refused before any write, with an `evolution.export.rejected` lifecycle log; allowed writes log `evolution.export.allowed` with the resolved path.

### Full Evolution Loop

```
 Use Kervan ────→ Trajectories recorded (every interaction)
      │                     │
      │                     ▼
      │            Complex task succeeds? (≥3 tools)
      │                 │          │
      │                Yes         No
      │                 │          │
      │                 ▼          ▼
      │         Extract skill   (skip)
      │         candidate
      │                 │
      │                 ▼
      │        Every 15 tasks → Self-evaluation nudge
      │                 │
      │                 ▼
      │        Agent creates/improves skills (via Evolve tool)
      │                 │
      │                 ▼
      │        Skills loaded in next session
      │                 │
      │                 ▼
      │        Better performance → Loop continues
      │                 │
      ▼                 ▼
 Session closes → on_session_close()
      │
      ├── Write session_summaries.jsonl
      ├── Write pending_review.json → next session prompt
      │
      ▼
  Export trajectories → data suitable for adapting DPO/RLHF datasets
```

---

Previous: [Context Mechanism](context.md) | [Index](./README.md) | Next: [System Prompt Construction](system-prompt.md)
