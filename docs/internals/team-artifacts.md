# Team Artifact Deliverables

[Home](../../README.md) > [internals](./README.md) > **Team Artifact Deliverables**

## 8. 📦 Team Artifact Deliverables & Persistence Pipeline

To maintain strict permission isolation without preventing autonomous teams from producing deliverables, `TeamExecutor` implements orchestrator-mediated artifact persistence:

**Lean sub-agent context (#141):** team sub-agents receive a lean append system prompt by default — a names-only skill list (`load_skills_for_prompt_lean`, no per-skill descriptions), WITHOUT the ~6.4k-char team-orchestration guidance block (sub-agents are leaf executors and cannot delegate). Selection lives in `executor.rs::select_subagent_append_prompt`; set `teams.lean_subagent_context: false` in `config.json` to restore exact full inheritance of the main agent's prompt.

```
[Agent Completes Turn]
         │
         ▼
[output_file declared?] ── No ──► [Normal Completion]
         │ Yes
         ▼
[extract_artifact_content]
  ├─ Matches target extension with language aliases (md/markdown, html/htm, py, rs, etc.)
  ├─ Tracks fence depth to preserve nested code blocks inside markdown
  └─ Extracts raw HTML/JSON blocks if present
         │
         ▼
[Path Traversal Validation]
  ├─ resolve_and_validate_path (normalizes and checks cwd boundaries)
  └─ Gate: rejects ../ escapes, absolute outside paths, and symlink escapes
         │ Valid
         ▼
[No-Clobber Gate]
  ├─ Path ∈ agent's own FileWrite/FileEdit writes and on-disk content ≠ final message?
  │    └─ Yes ──► skip persistence + ArtifactConflict warning (agent deliverable preserved)
  └─ No ──► continue
         │
         ▼
[Step 1: fs_atomic::write_atomic] ──► Temp file + Atomic Rename (G6 fixed)
         │
         ▼
[Step 2: CatalogEventLog::append_if] ──► Optimistic Compare Check (base_version)
         ├─ Success: Stream advances
         ├─ Unchanged: Hash matches latest event, no event appended
         └─ Conflict: Evaluates conflict_policy (keep_both, reject, supersede)
         │
         ▼
[Step 3: fs_atomic::replace_symlink_atomic] ──► Temp symlink + POSIX rename (G5 fixed)
         │
         ▼
[Step 4: TeamEvent Broadcast] ──► ArtifactSaved / ArtifactConflict / Error over IPC
```

This guarantees that headless sub-agents never require broad mutating permissions or filesystem write privileges to emit clean reports, documentation, or code deliverables, while preventing missing-pointer windows and partial-read anomalies.

---

Previous: [Tool Execution Pipeline](tool-execution.md) | [Index](./README.md) | Next: [Unified Catalog & Provenance Indexer](catalog.md)
