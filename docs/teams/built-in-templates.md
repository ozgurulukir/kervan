# Pre-Built Team Templates

[Home](../../README.md) > [teams](./README.md) > **Pre-Built Team Templates**

## 5.2 Pre-Built Team Templates

When invoking teams via `TeamTool` (or `/team run`), several specialized templates are available out-of-the-box:

| Template        |   Mode   | Sub-Agents                       | Description                                                                       |
| :-------------- | :------: | :------------------------------- | :-------------------------------------------------------------------------------- |
| `code_review`   | Sequence | `scanner` → `reviewer`           | Static analysis followed by architectural and security review.                    |
| `audit`         | Sequence | `auditor` → `reporter`           | Security boundary vulnerability audit and executive report synthesis.             |
| `feature_impl`  | Sequence | `architect` → `coder` → `tester` | Architectural design, code implementation, and hermetic verification.             |
| `test_coverage` | Sequence | `runner` → `author`              | Test gap analysis followed by test case authoring and regression suite expansion. |

---

Previous: [Per-Agent Policy & Artifact Deliverables](agent-policies.md) | [Index](./README.md) | Next: [Multi-Project Fleet Orchestration](fleet-orchestration.md)
