# DAG Workflow Template Schema

[Home](../../README.md) > [teams](./README.md) > **DAG Workflow Template Schema**

## 5. DAG Workflow Template Schema

DAG workflows are defined in JSON files matching the `AgentTeam` schema:

```json
{
  "id": "code-review-dag",
  "name": "Full Stack Code Review",
  "mode": "dag",
  "created_at": "2026-09-11T00:00:00Z",
  "task": "Perform automated code quality and security review",
  "budget": {
    "max_cost_usd": 2.0,
    "max_tokens": 30000,
    "max_time_secs": 300
  },
  "agents": [
    {
      "id": "linter",
      "role": "Linter & Style Inspector",
      "prompt": "Run cargo clippy and report style violations.",
      "tools": ["Shell", "Read"],
      "allowed_tools": ["Shell", "Read"],
      "max_turns": 10,
      "dependencies": []
    },
    {
      "id": "test-runner",
      "role": "Hermetic Test Verifier",
      "prompt": "Run the test suite and check for flaky tests.",
      "tools": ["Shell"],
      "allowed_tools": ["Shell"],
      "max_turns": 15,
      "dependencies": []
    },
    {
      "id": "summarizer",
      "role": "Lead Reviewer",
      "prompt": "Synthesize results from linter and test-runner into a PR review.",
      "tools": ["Read"],
      "allowed_tools": ["Read"],
      "max_turns": 5,
      "expects": ["out/review.md"],
      "dependencies": ["linter", "test-runner"]
    }
  ]
}
```

Per-agent optional fields include `output_file` (single deliverable path persisted automatically) and `expects` (paths that must exist as non-empty files when the agent finishes, or the agent — and its DAG node — fails). See [Per-Agent Policy & Artifact Deliverables](agent-policies.md) for the validation rules.

Previous: [Gateway Slash Commands (/team)](slash-commands.md) | [Index](./README.md) | Next: [Per-Agent Policy & Artifact Deliverables](agent-policies.md)
