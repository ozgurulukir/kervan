# Plan 2: Staleness Detection & Freshness Engine

> **Scope:** Multi-axis staleness checking (Git delta, uncommitted tree, DAG dependencies, TTL, content hashing) and smart rebuild gates (`--if-stale`).  
> **Target Date:** 2026-09-12  
> **Status:** Completed

---

## 1. Executive Summary

Autonomous agent teams produce costly deliverables (tokens, time, API quota). Currently, BaoClaw has no mechanism to determine whether an existing deliverable or cached component is up-to-date or obsolete. If the codebase evolves, documentation and audit reports silently become outdated; conversely, developers frequently re-run identical workflows unnecessarily.

This plan introduces the **Freshness Engine** in `baoclaw-core/src/engine/catalog/freshness.rs`:

1. **Multi-Axis Staleness Detection**:
   - **Git Delta Tracker**: Compares the generation commit SHA with current `HEAD`. If files within the target scope (`src/**`, `Cargo.lock`, etc.) have changed, marks the artifact `Stale`.
   - **Working Tree Dirtiness**: Detects uncommitted local changes (`git status --porcelain`) affecting scoped files.
   - **Non-Git Mtime Fallback**: In non-git directories, checks filesystem `mtime` against the artifact's `created_at` timestamp.
   - **DAG Upstream Dependency Invalidation**: If an upstream agent's output is dirty or recomputed, automatically propagates dirtiness downstream.
   - **Content Hash & Mtime Check**: Validates the physical deliverable on disk against its catalog hash.
   - **Temporal TTL & Decay**: Enforces maximum freshness duration per category.
2. **Smart Execution Gate (`--if-stale`)**:
   - Skips expensive query loops when deliverables remain valid, functioning like an intelligent `make`/`ninja` build gate for AI agent workflows.
   - Supports sub-graph skipping: passes pre-existing fresh artifacts to downstream waves without re-running completed root agents.

---

## 2. File Structure & Target Architecture

```
baoclaw-core/src/engine/catalog/
├── freshness.rs            # FreshnessEngine, FreshnessStatus, StalenessReason
├── policy.rs               # FreshnessPolicy, ScopeFilter, TtlRule
└── tests/
    └── freshness_tests.rs  # Multi-axis staleness test scenarios
```

---

## 3. Detailed Data Models & Policy Rules

### 3.1. Freshness Status & Reasons

```rust
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", content = "details", rename_all = "snake_case")]
pub enum FreshnessStatus {
    Fresh,
    Stale(StalenessReason),
    Expired { elapsed_secs: u64, ttl_secs: u64 },
    Dirty { upstream_urns: Vec<String> },
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum StalenessReason {
    GitDelta {
        base_sha: String,
        head_sha: String,
        affected_files: Vec<String>,
    },
    WorkingTreeDirty {
        modified_files: Vec<String>,
    },
    MtimeOutdated {
        source_file: String,
        source_mtime: chrono::DateTime<chrono::Utc>,
        artifact_created: chrono::DateTime<chrono::Utc>,
    },
    ContentMismatch {
        expected_hash: String,
        actual_hash: String,
    },
    UpstreamModified {
        upstream_urn: String,
    },
    PolicyViolation {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FreshnessPolicy {
    /// Glob patterns of source files that invalidate this item if modified
    pub scope_paths: Vec<String>,
    /// Maximum time-to-live before requiring a refresh
    pub ttl_secs: Option<u64>,
    /// Whether Git branch divergence triggers invalidation
    pub invalidate_on_branch_change: bool,
    /// Whether uncommitted working tree edits trigger invalidation
    pub check_working_tree: bool,
}
```

---

## 4. Implementation Tasks

### Task 2.1: Implement Freshness Models & Policies

- [x] Create `baoclaw-core/src/engine/catalog/policy.rs`.
- [x] Define `FreshnessPolicy`, `FreshnessStatus`, and `StalenessReason`.
- [x] Implement default policies per `IndexCategory`:
  - `Artifact`: Invalidate on Git commit delta or uncommitted changes within project scope paths, TTL 7 days.
  - `Skill`: Invalidate on `SKILL.md` content hash change or file deletion.
  - `Prompt`: Invalidate on DAG JSON template hash change.
  - `Plugin`: Invalidate on binary hash change or socket disconnect.
  - `Memory`: Invalidate via existing memory decay curve.

### Task 2.2: Git Delta & Working Tree Staleness Checker

- [x] Create `baoclaw-core/src/engine/catalog/freshness.rs`.
- [x] Implement `GitDeltaChecker`:
  - Inspect repository `HEAD` via `git rev-parse HEAD`.
  - Check uncommitted working tree if `policy.check_working_tree`:
    `git status --porcelain -- <scoped_paths>`.
    If modified files found $\rightarrow$ `FreshnessStatus::Stale(StalenessReason::WorkingTreeDirty { ... })`.
  - If `entry.provenance.git_commit == Some(head_sha)` and tree is clean $\rightarrow$ Git status is `Fresh`.
  - If commits differ, execute diff scan:
    `git diff --name-only <base_sha>..<head_sha>`.
  - Filter changed paths against `policy.scope_paths`.
  - If matching files exist, return `FreshnessStatus::Stale(StalenessReason::GitDelta { ... })`.
- [x] Non-Git fallback: If `.git` does not exist in workspace, recursively inspect file modification times (`mtime`) in scope against `entry.created_at`.
- [x] Implement fast-path caching: Memoize `git diff` results per `(base_sha, head_sha)` pair during a single daemon session.

### Task 2.3: Upstream DAG Dirtiness Propagation

- [x] Implement dependency tracking in `CatalogStore`:
  - Store dependency links (`IndexEntry.metadata["dependencies"] = ["urn:..."]`).
  - Store input hashes: each artifact records the hashes of its input deliverables.
  - When an artifact is updated or invalidated, recursively invalidate all dependents:
    ```rust
    pub async fn invalidate_recursive(&self, root_urn: &str) -> Vec<String>;
    ```
- [x] Broadcast invalidation event over IPC:
      `CatalogEvent::EntryInvalidated { urn, reason }`.
- [x] Add unit test verifying cascading invalidation from `security-scan` $\rightarrow$ `merge-report` $\rightarrow$ `final-doc`.

### Task 2.4: Content Hash & Physical Integrity Checker

- [x] Implement `verify_physical_integrity(entry: &IndexEntry, cwd: &Path)`:
  - If file does not exist on disk $\rightarrow$ `FreshnessStatus::Missing`.
  - Read bytes and verify SHA-256 matches `entry.content_hash`.
  - If modified outside BaoClaw $\rightarrow$ `FreshnessStatus::Stale(ContentMismatch)`.

### Task 2.5: Smart Rebuild CLI Gate (`--if-stale`) & Subgraph Skipping

- [x] Update `baoclaw-core/src/bin/bao-team.rs`:
  - Add `--if-stale` flag to `bao-team run`.
  - Before spawning team on daemon, resolve target leaf artifacts from DAG.
  - Query `kit.catalog.check_freshness(&leaf_urn)`.
  - If all leaf deliverables are `Fresh`:
    - Print: `⚡ Deliverable is fresh (commit <sha>). Skipping execution.`
    - Print paths of cached artifacts.
    - Exit 0 without consuming tokens.
  - If any leaf deliverable is `Stale` or `Missing`:
    - Check intermediate wave deliverables. If root agent artifacts are `Fresh`, inject their existing file contents into downstream agents' initial prompt context and skip re-executing the root wave.
    - Proceed with execution of remaining stale waves.

---

## 5. Verification & Testing

1. **Git Delta Tests**:
   - Create a git commit in tempdir, generate an artifact, make a new commit modifying a scoped file, verify status transitions from `Fresh` $\rightarrow$ `Stale`.
   - Make a commit modifying an out-of-scope file (e.g. `README.md` when scope is `src/**`), verify status remains `Fresh`.
2. **Working Tree Dirtiness Tests**:
   - Keep HEAD unchanged but modify a scoped file locally; verify `WorkingTreeDirty` is reported.
3. **Cascading Invalidation Tests**:
   - Register 3 linked artifacts; invalidate root; assert downstream items transition to `Dirty`.
4. **CLI End-to-End Test**:
   - Run `bao-team run software_audit_dag.json --if-stale` twice in succession.
   - First run completes full execution; second run immediately succeeds via cache.

---

## 6. Execution Log

- **Policy & Status Models**: Implemented `FreshnessStatus` (`Fresh`, `Stale`, `Expired`, `Dirty`, `Missing`), `StalenessReason`, `FreshnessPolicy`, and per-category default policies in `baoclaw-core/src/engine/catalog/policy.rs`.
- **Multi-Axis FreshnessEngine**: Created `FreshnessEngine` in `baoclaw-core/src/engine/catalog/freshness.rs` featuring memoized git diff analysis, git status dirty working tree check, non-git filesystem mtime comparison, file content SHA-256 integrity check, and branch invalidation.
- **Upstream DAG Cascading Invalidation**: Added `invalidate_recursive(root_urn)` to `CatalogStore` in `baoclaw-core/src/engine/catalog/store.rs`, broadcasting `CatalogEvent::EntryInvalidated` across subscribers and updating metadata flags.
- **IPC Protocol & Surface Parity**: Added `catalogFreshness` method to `baoclaw-core/src/ipc/router.rs`, `baoclaw-core/src/shared_client/catalog.rs`, and updated TypeScript IPC contract in `ts-ipc/protocol.ts` and `ts-ipc/protocol.test.ts`.
- **Built-in CatalogTool Actions**: Extended `CatalogTool` in `baoclaw-core/src/tools/builtins/catalog_tool.rs` with `"status"` and `"freshness"` actions for headless engine discovery and inspection.
- **Smart Rebuild CLI Gate**: Implemented `--if-stale` flag for `bao-team run` and `bao-team catalog status <urn|path>` in `baoclaw-core/src/bin/bao-team.rs`, supporting instant cached execution bypass when all target deliverables remain fresh.
- **Quality Gates**: All 1,192 library tests, 16 `bao-team` binary tests, 11 daemon binary tests, and 101 TypeScript IPC workspace tests pass with zero clippy or compiler warnings.
