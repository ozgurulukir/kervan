# Provider Onboarding

[Home](../../README.md) > [configuration](./README.md) > **Provider Onboarding**

## Provider Onboarding (`kervan init`)

The frictionless path for first-run provider setup. The wizard writes the same
`model_profiles` format shown above — manual editing remains fully supported.

- **Presets**: `anthropic`, `openai`, `openrouter`, `glm` (Zhipu bigmodel.cn,
  Anthropic-compatible), `deepseek`, `opencode-go` (OpenCode Go — subscription
  gateway, OpenAI-compatible), `ollama` (local), plus generic
  `custom-openai` / `custom-anthropic` endpoints. Base URL, model, and context
  window come from the preset and stay editable.
- **OpenCode Go caveat**: `opencode-go` points `base_url` at
  `https://opencode.ai/inference/go/openai/v1`, reads its key from
  `OPENCODE_API_KEY`, and prefills `glm-5.3-flash` with a `1_000_000` context
  window (the gateway's own `GET /models` reports `limit.context: 1000000` for
  that id; its live catalog — 30 models at the time of writing, including free
  variants such as `beam-free` and `longcat-2.5-free` — is listed there too).
  Model ids go on the wire bare
  (`glm-5.3-flash`), not prefixed; the `opencode-go/<model-id>` form is the
  opencode CLI's own provider-qualified spelling, so leave `model` unprefixed in
  `config.json`. That gateway requires the `x-opencode-session` header on every
  request; Kervan adds it automatically for any `opencode.ai` base URL — see
  [Provider Routing Headers](provider-routing-headers.md). No extra setup.
  Its `GET /models` route exists — `200` unauthenticated, `401` for a bad key —
  so the wizard's endpoint probe either validates it as `ok` or reports an
  `auth` failure; it never falls into the no-models-route path, and a `401`
  still saves the profile without promoting it over a working primary.
- **Environment detection**: `ANTHROPIC_API_KEY` / `OPENAI_API_KEY` already in
  the environment are detected (masked display) and offered for reuse; the
  chosen preset's own variable (`OPENROUTER_API_KEY`, `DEEPSEEK_API_KEY`,
  `OPENCODE_API_KEY`, …) is detected the same way.
- **Verify before save**: a free authenticated metadata call
  (`GET /v1/models`, no billable completion) classifies the endpoint as
  `ok` / `auth` / `unsupported` / `client_error` / `server_error` /
  `unreachable`. `404` is treated as "reachable, key unverified" so
  Anthropic-compatible proxies without a models route still save cleanly.
- **Never overwrite a working setup**: when verification fails, the draft is
  saved but the existing primary profile stays untouched; `--strict-probe`
  aborts without saving anything.
- **Atomic secret handling**: config writes are atomic with `0600`
  permissions; the key never appears in shell echo, logs, or the probe URL.
- **Closed stdin fails loudly**: EOF while a prompt is waiting (piped stdin
  for the exported prompt helpers, a closed terminal, or Ctrl-D at the hidden
  raw-mode prompt) rejects with
  `OnboardEofError` instead of re-prompting forever — the hidden prompt
  restores raw mode before rejecting — and the wizard prints `Input closed —
re-run kervan init in a terminal.` and returns `1` (#1318, #1330).

| Flag                   | Meaning                                      |
| ---------------------- | -------------------------------------------- |
| `--preset <id>`        | Provider preset (see list above)             |
| `--profile <name>`     | Profile name to create or update             |
| `--api-type <type>`    | Protocol: `anthropic` \| `openai`            |
| `--base-url <url>`     | Custom base URL (empty = protocol default)   |
| `--model <model>`      | Model id                                     |
| `--api-key <key>`      | API key (prefer env vars in CI)              |
| `--context-window <n>` | Context window in tokens                     |
| `--no-probe`           | Skip the verification call                   |
| `--strict-probe`       | Abort without saving when verification fails |

Previous: [Main Configuration](main-config.md) | [Index](./README.md) | Next: [Provider Routing Headers](provider-routing-headers.md)
