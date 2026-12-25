# Team Architecture

[Home](../../README.md) > [teams](./README.md) > **Team Architecture**

## 2. Team Architecture

Teams run under the resident Kervan daemon (`kervan-core`) and stream live lifecycle events
to connected clients (CLI, Gateways, and the `kervan-team` Cockpit).

```mermaid
flowchart LR
    Client["kervan-team CLI / Cockpit\nOR Chat Gateways"]
    Socket["Unix Domain Socket\n(JSON-RPC 2.0 NDJSON)"]
    Daemon["Kervan Daemon\n(TeamExecutor)"]
    Gate["CheckpointGate\n(Human-in-the-Loop)"]
    Agents["Isolated Sub-Agents\n(Headless Engine Kit)"]

    Client <-->|teamSpawnAndRun / teamSubscribe| Socket
    Socket <--> Daemon
    Daemon --> Gate
    Gate --> Agents
    Agents -->|team/* streaming events| Daemon
```

### 2.1 State Sharing & Checkpoint Gates

- **Shared State**: Sub-agents access and mutate a structured `SharedState` map across waves.
- **Checkpoint Gates**: In step-by-step mode (`--step`), execution pauses after each wave, allowing humans to inspect outputs, inject state overrides, or abort before subsequent waves run.

---

Previous: [Multi-Agent Team Orchestration (kervan-team)](overview.md) | [Index](./README.md) | Next: [kervan-team Workbench & Cockpit](workbench.md)
