# System Prompt Construction

[Home](../../README.md) > [internals](./README.md) > **System Prompt Construction**

## 4. 📋 System Prompt Construction

The system prompt is assembled in 5 ordered layers. The order matters for API prompt caching — stable layers come first:

```
┌──────────────────────────────────────────────────────────┐
│ Layer 1: Core System Prompt                              │
│   • Default: "You are a helpful AI coding assistant."    │
│   • Override: custom_system_prompt in config             │
│   • Includes: "show full content" instruction            │
│   • Cache: cache_control = ephemeral                     │
├──────────────────────────────────────────────────────────┤
│ Layer 2: Working Directory                               │
│   • Current cwd path                                     │
│   • Instructs agent to output full file content          │
├──────────────────────────────────────────────────────────┤
│ Layer 3: Project Instructions                            │
│   • From KERVAN.md (project root or .kervan/)          │
│   • Loaded once, cached across turns                     │
│   • Also loads .kervan/rules/*.md (path-filtered)       │
├──────────────────────────────────────────────────────────┤
│ Layer 4: Append System Prompt                            │
│   • Skills (personal ~/.kervan/skills/ + project)       │
│   • Long-term memory (facts, preferences, decisions)     │
│   • Evolution prompt (pending reviews, skill candidates) │
├──────────────────────────────────────────────────────────┤
│ Dynamic <system-reminder> (in last USER message)         │
│   • NOT in system prompt — preserves cache stability     │
│   • Git status (branch, changed files)                   │
│   • Session memory (rolling summary)                     │
└──────────────────────────────────────────────────────────┘
```

**Why this split?** The static layers (1-4) are tagged with `cache_control: ephemeral` so the API provider can cache the prefix. Only the dynamic `<system-reminder>` changes every turn — and it's injected into the user message, not the system prompt, so the system prompt cache stays warm.

**How skills & memory are loaded:**

1. At daemon startup: `load_skills_for_prompt_gated(cwd, gate)` (`discovery/skills.rs`, wired from `startup.rs`) → discovers skill `.md` files, hides project-scope skills the workspace trust gate (§14) has not admitted, and freezes a **names-only catalog** into the prompt — full instructions load on demand through the `Skill` tool; `MemoryStore::load()` → reads global `~/.kervan/memory.jsonl` (per-query prompt assembly merges the cwd's project store when one resolves, #1367 — see [Memory Mechanism](memory.md))
2. The skill catalog is frozen into the append prompt at startup (it doesn't change mid-session; a config-reload re-seed updates the live gate snapshot)
3. Long-term memory and evolution nudges are the exception: the engine re-renders that fragment **once per query** (`query_engine.rs`), so mid-session `MemoryTool` saves and pending reviews reach the model without a restart — but they change rarely enough that the prefix cache stays warm between changes. By default, a query-scored `## Relevant memory` block is rendered directly before the main long-term fragment (which stays at the prompt tail) and the shown entries are reinforced via `record_recall` (`memory.relevant_prefetch` and `memory.prompt_recall_boost`, #1363; set either `false` to opt out) — see [Memory Mechanism](memory.md)

---

Previous: [Evolution Mechanism](evolution.md) | [Index](./README.md) | Next: [Model Fallback Mechanism](model-fallback.md)
