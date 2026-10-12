---
name: team-worktrees
description: Ephemeral Git worktree isolation for parallel sub-agents with in-memory conflict detection and merge strategies.
---

# Ephemeral Git Worktree Isolation (`team-worktrees`)

This skill covers how to run parallel sub-agents in hermetic Git worktree sandboxes using `TeamTool(isolate_worktrees: true)`.

---

## 1. Why Use Worktree Sandboxes?

When orchestrating parallel agents or multi-wave DAG teams that modify files (e.g. concurrent refactoring, independent sub-package development, parallel test generation), sharing a single working directory causes dirty tree collisions, git index locks, race conditions, and compiler build-lock contention (`cargo build`, `npm run build`).

Enable **Ephemeral Git Worktree Isolation** (`isolate_worktrees: true`) to give each parallel agent a completely isolated physical worktree.

---

## 2. Invocation Example

```json
{
  "task": "Develop backend storage engine and frontend dashboard in parallel.",
  "mode": "dag",
  "isolate_worktrees": true,
  "git_merge_strategy": "commit",
  "agents": [
    {
      "id": "backend_dev",
      "role": "Storage Engineer",
      "prompt": "Implement SQLite WAL event store in src/db/...",
      "dependencies": []
    },
    {
      "id": "frontend_dev",
      "role": "UI Engineer",
      "prompt": "Implement React visualization components in src/ui/...",
      "dependencies": []
    }
  ]
}
```

---

## 3. Configuration Parameters

- `isolate_worktrees` (boolean, required for isolation): Allocates dedicated ephemeral worktrees branched from `HEAD`.
- `git_merge_strategy` (string, optional): Wave barrier merge strategy:
  - `"commit"` (default): Creates a fast-forward or clean 3-way merge commit upon wave completion.
  - `"squash"`: Stages file modifications directly into the working tree and index (`git merge --squash`) without committing, allowing the user to review changes via `git diff` and author their own commit message.
- `git_author` (object, optional): `{ "name": "...", "email": "..." }`. Overrides Git author identity for task and merge commits. By default, inherits the user's authentic local/global Git identity from `git config user.name` / `user.email`.

---

## 4. Key Capabilities & Invariants

### 1. Physical Filesystem Sandboxing

- Each parallel sub-agent is allocated a dedicated worktree under `.baoclaw/worktrees/<team_id>-<agent_id>/` branched from `HEAD`.
- The sub-agent's tool context (`cwd`) is locked to this directory; all edits, bash scripts, builds, and tests run hermetically without polluting the host workspace.

### 2. Author Identity Inheritance (Safe for Public GitHub)

- Commits inherit your authentic local/global Git identity (`git config user.name` and `git config user.email`) by default.
- Pushing your branches to remote hosts attributes commits directly to your genuine account rather than bot or machine emails.
- Custom tracking identities can be configured via `git_author: { name: "...", email: "..." }`.

### 3. Merge Strategies & Staging Ownership

- `"commit"`: Fast-forwards or creates clean 3-way merge commits upon task completion.
- `"squash"`: Stages all modifications into the host working tree and index without committing, preserving user Git staging ownership.

### 4. Zero-Side-Effect Pre-Flight Conflict Checking

- Before touching your repository, `WorktreeManager` checks 3-way merges completely in memory via `git merge-tree`.
- If a merge conflict occurs:
  - The host repository remains 100% clean and untouched (zero conflict markers).
  - The worktree is preserved on disk for inspection.
  - The task fails fast with actionable conflict diagnostics naming conflicting files.
