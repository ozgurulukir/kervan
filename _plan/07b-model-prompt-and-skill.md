# Plan 07B: Model Cognitive Layer (Prompt & Skill)

> **Target:** `baoclaw-core/src/startup.rs`, `baoclaw-core/src/main.rs`, `.baoclaw/skills/team-orchestration/SKILL.md`  
> **Status:** Completed  
> **Prerequisites:** Plan 07A (`TeamTool` registered in tail)

---

## 1. Objective

Provide the LLM with clear decision rubrics in the system prompt so it reliably chooses between direct tool execution, single sub-agents (`AgentTool`), and multi-agent teams (`TeamTool`). Supply a rich on-demand skill (`team-orchestration`) for advanced DAG patterns.

---

## 2. Deliverables & Changes

### 2.1 System Prompt Enrichment (`baoclaw-core/src/startup.rs`)

Updated `load_prompts_and_memory` / `append_system_prompt` to include `build_team_guidance_prompt()`:

- **Decision Rubric:**
  - _Direct tool calls:_ Simple file edits, grep searches, single commands.
  - _`AgentTool` (single sub-agent):_ Isolated scratchpad investigation, long web searches, or single scripts.
  - _`TeamTool` (multi-agent team):_
    - Wide-scope analysis (Security, Performance, QA).
    - Dependent multi-stage workflows (Analyze -> Plan -> Implement -> Verify).
    - Large refactors spanning multiple packages/modules.
- **Role & Least Privilege Rules:**
  - Emphasize giving read-only tools to audit agents and write/bash tools only to implementers.
- **Inter-Agent Blackboard Communication:**
  - Instruct the model to define shared state keys so downstream agents can consume upstream discoveries.

### 2.2 Built-in Skill (`.baoclaw/skills/team-orchestration/SKILL.md`)

Created comprehensive skill file with:

- Frontmatter:
  ```yaml
  name: team-orchestration
  description: Design, validate, and execute multi-agent DAG teams using TeamTool and the bao-team workbench.
  ```
- **Standard Archetypes:**
  1. _Software Audit Team (DAG)_
  2. _Refactor Analysis Team (Sequential)_
  3. _Bug Hunter & Root Cause Analysis Team (DAG)_
- **Shared State Conventions:** Examples of passing structured JSON or markdown across waves.
- **Error Recovery & Topological Waves:** What to do when an upstream node fails or returns partial results.
- **CLI Workbench:** `bao-team run`, `validate`, `dot`.

---

## 3. Hermetic Tests

1. `test_system_prompt_contains_team_guidance()`: Asserts that the generated prompt fragment contains team decision rules and tool references when enabled, and omits them when disabled.
2. `test_team_orchestration_skill_discovery_and_loading()`: Uses `SkillTool` to locate and load `team-orchestration`, asserting valid markdown and YAML frontmatter.
3. `test_discover_skills_directory_format()`: Verifies that directory-based skills (`<name>/SKILL.md`) extract name, source, and description correctly.

---

## 4. Verification Gate

```bash
cargo test --lib discovery::skills
cargo test --lib tools::builtins::skill_tool
cargo test --bin baoclaw-core startup
```

---

## 5. Implementation Log

- **2026-09-11**:
  - Authored `.baoclaw/skills/team-orchestration/SKILL.md` covering archetypes, JSON DAG schemas, blackboard state, and least privilege.
  - Implemented `build_team_guidance_prompt()` in `baoclaw-core/src/startup.rs` and wired into `load_prompts_and_memory`.
  - Updated `main.rs` to pass `baoclaw_config.teams.enabled` to `load_prompts_and_memory`.
  - Added unit tests in `startup.rs`, `skill_tool.rs`, and `skills_tests.rs`.
  - Verified with 1,132 lib tests, bin startup tests, clippy, and fmt.
  - Diff review findings and refinements:
    - Fixed split doc comment between `build_team_guidance_prompt` and `load_prompts_and_memory` in `startup.rs`.
    - Made `test_team_orchestration_skill_discovery_and_loading` fully hermetic using an isolated tempdir and compile-time `include_str!` embedding.
    - Cleaned markdown headings in `SKILL.md` to remove trailing punctuation.
