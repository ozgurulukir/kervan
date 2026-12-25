# Multi-Agent Team Orchestration (kervan-team)

[Home](../../README.md) > [teams](./README.md) > **Multi-Agent Team Orchestration (kervan-team)**

Kervan provides a hybrid multi-agent team orchestration system designed for high-concurrency,
directed acyclic graph (DAG) workflows, and interactive human-in-the-loop oversight.
Teams can execute complex, multi-stage engineering tasks across parallel waves, sequential steps,
or dependency graphs.

---

## 1. Overview

A Kervan team coordinates multiple specialized sub-agents toward a shared objective.
Execution operates in one of three modes:

- **Parallel**: Executes independent sub-agents concurrently.
- **Sequence**: Chains sub-agents in a strict linear pipeline where each agent consumes output from the previous one.
- **DAG**: Schedules sub-agents according to dependency graphs, executing agents in topological waves with parallel branch execution.

### 1.1 Upstream Context Propagation

In **DAG mode**, whenever an agent declares dependencies on upstream agents (`"dependencies": ["dep1", "dep2"]`), the execution engine automatically collects the completed upstream agents' textual reports and prepends them to the dependent agent's prompt under an `# Upstream Agent Results` section:

```markdown
# Upstream Agent Results

## [dep1] (Static Analyzer)

<Structured findings from dep1>

## [dep2] (Dependency Auditor)

<Structured findings from dep2>
```

This guarantees that downstream synthesis, triage, or verification agents receive direct, structured context from preceding waves once the listed `dependencies` are declared, without manual message piping.

```mermaid
flowchart TD
    subgraph W0["Wave 0 (Parallel Roots)"]
        Scanner["Static Scanner\n(analyzer)"]
        DepCheck["Dependency Auditor\n(auditor)"]
    end

    subgraph W1["Wave 1 (Synthesis)"]
        Reviewer["Security Reviewer\n(synthesizer)"]
    end

    subgraph W2["Wave 2 (Verification)"]
        Fixer["Patch Verifier\n(verifier)"]
    end

    Scanner --> Reviewer
    DepCheck --> Reviewer
    Reviewer --> Fixer
```

---

Previous: [Gateway Prompt Behavior](../permissions/gateway-prompts.md) | [Index](./README.md) | Next: [Team Architecture](architecture.md)
