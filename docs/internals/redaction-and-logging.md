# Tool-Output Redaction & Operational Logging

[Home](../../README.md) > [internals](./README.md) > **Tool-Output Redaction & Operational Logging**

## Contents

- [Provider-facing hygiene (#1195)](#provider-facing-hygiene-1195)
- [Scrubbing on telemetry and search paths (#1187)](#scrubbing-on-telemetry-and-search-paths-1187)
- [See also](#see-also)

## 16. 🔒 Tool-Output Redaction (`engine/security.rs::redact_secrets`)

Every tool result, command output and exported trajectory row passes through
`redact_secrets` before anyone reads it (and again before it reaches a prompt,
a log or the wire). It is deliberately small — ten regex rules, a marker and a
merge — so its behaviour is stated here as it IS, not as an aspiration:

- **Patterns.** `Bearer <token>`, a `key = value` rule (`api_key`, `token`,
  `secret`, `password`, case-insensitive, `:` or `=`), `sk-…`, `ghp_…`,
  `github_pat_…`, `AKIA…` (AWS), `xox[baprs]-…` (Slack), basic-auth
  credentials in URLs (`scheme://user:pass@…`) and headers (`Basic <base64>`),
  and PEM private-key blocks (`-----BEGIN … PRIVATE KEY-----` plus its base64
  body lines; a bare header matches too, so an unterminated block still loses
  its marker). Adding a rule is the only way to widen what counts as a secret;
  the span logic below never decides _whether_ something is a secret.
- **Quote-aware key, whole-run value (#465).** The key may be wrapped in
  quotes (the common JSON shape, `{"api_key": "…"}` matches), and the value is
  the rest of the non-whitespace run after the separator, terminating on a
  quote — so base64 blobs with `+`/`/`/`=` padding, env-style
  keyword-prefixed assignments (`TELEGRAM_BOT_TOKEN=…`) and URLs with embedded
  credentials are masked as a whole instead of being truncated at the first
  `/` or `+`. Over-redaction of a non-secret run is accepted as the safer
  trade; only trailing sentence punctuation (`,.;:!?)]}`) is trimmed back off
  the span so surrounding prose stays readable. A quoted value containing
  whitespace is still best-effort: masking stops at the first space.
- **One input, union of spans.** All rules are matched against the SAME input
  text and the union of their byte spans is masked with `[REDACTED]`. A rule can
  no longer consume a prefix of a longer secret and hand the remainder back
  (`api_key: api_key=SECRET` used to leave `=SECRET` in the clear, #384).
- **Overlapping keyword scan.** The `key = value` rule is matched at _every_
  plausible start offset (an ASCII letter), not through `find_iter` — a
  non-overlapping scan never examines a pair nested inside another pair's value
  (`api_key: api_key: SECRET` used to leak the inner secret, #388). The span
  union then collapses the nesting into one marker.
- **Single pass for nesting.** Nesting resolves in ONE pass (pinned by
  `redaction_resolves_nesting_in_a_single_pass`); the loop only re-runs while a
  pass changed something, and `MAX_REDACTION_PASSES = 8` is a termination bound
  on adversarial input, never the mechanism.
- **Touching, not overlapping, spans stay separate.** Two neighbouring secrets
  keep two markers; only genuinely overlapping spans merge into one.
- **Fail-open by construction.** An unparsable/malformed input is returned
  unchanged rather than dropped, and masking never removes non-matched text:
  the function is a pure `&str -> String`.

A shared vector set (`ISSUE_465_VECTORS` in `security.rs`, mirrored in
`ts-ipc/logger.test.ts`) pins both the Rust and TypeScript redaction to the
same fixtures: quoted JSON keys, nested pairs, base64/URL values, env-style
assignments, PEM blocks and basic-auth headers must be fully redacted on both
sides. The TypeScript logger mirrors the span-union algorithm and adds two
shape-only rules for bare chat bot / app tokens (no keyword prefix); the Rust
side stays keyword- and credential-shape driven.

## 17. 📝 Structured Operational Logging (`src/logging.rs`)

All daemon-runtime lifecycle and warning lines across engine, API, fixture,
MCP, mesh, permissions, tools, and shared-client handlers are emitted through
`tracing` via the `log_lifecycle!` macro (`kind = "lifecycle"`), not bare
`eprintln!`. The macro preserves the operator-grepped message verbatim and adds
`session_id`, `client_id`, `run_id`, and `cwd` where the call site has them; it
never captures credentials or prompts. `logging::init()` installs one
process-wide subscriber at both entry points (`main.rs`, `kervan-team.rs`),
reading `RUST_LOG` (default `info`) and `KERVAN_LOG_FORMAT` once. Text lines
carry a `YYYY-MM-DDTHH:MM:SS.ssssssZ` prefix; JSON lines flatten fields to the
top level so `kind` / `session_id` / `client_id` / `run_id` / `cwd` are directly
queryable. Both layers write to stderr, which daemon mode redirects to its log
file; stdout program output is untouched. The shipped systemd unit and launchd
plist set `KERVAN_LOG_FORMAT=json`.

`logging.rs` unit tests install a thread-local subscriber with an in-memory
writer and assert the emitted bytes — timestamp, level, `kind`, structured
fields and verbatim wording — while `tests/daemon_logging_guard_test.rs` adds
both end-to-end JSON/text timestamp and reconnect-correlation behavioral checks
and a scoped production lint blocking bare `eprintln!` outside the CLI
operator surfaces.

CLI error paths and dedicated CLI modules (`main.rs` pre-daemon validation
exits, `bin/kervan-team.rs`, `mesh_cli.rs`, `skills_cli.rs`,
`skills_install.rs`, `trust_cli.rs`, `team_cli/`) stay on `eprintln!`: they
are operator-facing command output, not lifecycle telemetry, and must not be
hidden by `RUST_LOG`. (Session resume restoration was also split into
`src/ipc/lifecycle_resume.rs` so `src/ipc/lifecycle.rs` stays under 300 lines.)

## Provider-facing hygiene (#1195)

`gh pr list` uses the scalar `author` field (the nested `author{login}` selection is rejected by real `gh`), and `gh pr create` parses the printed URL for the new PR number then fetches full fields with `gh pr view`; `--json` is not a `pr create` flag. Provider error bodies are scrubbed before entering `ApiError` (and therefore IPC events and gateway rendering), `Retry-After` is scrubbed and truncated before logging, and unsupported non-PDF document attachments are visibly rejected instead of replaced by a silent stub. Both provider adapters now run those steps through a `WireScrubber` built from the daemon's loaded `KervanConfig::wire_secret_values()` (#1220), not `WireScrubber::default()`: credential-shape patterns alone cannot redact a configured non-pattern secret that a provider echoes in a 4xx body. The daemon installs it via `UnifiedClient::with_scrubber`, with a runtime test exercising both enum arms. When the active profile has no `api_key`, the resolved `OPENAI_API_KEY` / `ANTHROPIC_API_KEY` value is added to that same exact-secret list before either scrubber is built, so an env-sourced credential echoed by a provider is redacted too. Runtime tests reflect a config secret and an env-sourced key from a local 400 endpoint through the adapters and assert `[REDACTED_SECRET]` in the resulting `ApiError`. Mid-stream `error` frames on an otherwise-200 SSE stream (#1250) go through the same scrubber before becoming `ApiError` in both adapters — Anthropic `sse_stream` (including the EOF flush of a trailing unterminated frame) and OpenAI `normalize` (scrubbed before the 200-char truncation, so a secret straddling the cut cannot leak as a partial fragment) — with local-SSE-server regression tests asserting the marker is present and the raw configured secret absent.

## Scrubbing on telemetry and search paths (#1187)

Telemetry writes and `telemetryEvents` reads use the collector's installed `WireScrubber` (including configured exact secrets), not `WireScrubber::default()`, including the shared-client fallback collector, which now reads secrets from the daemon's loaded config instead of reloading (and possibly writing) one. Catalog excerpts are canonicalized and re-checked against the workspace root before reading (an in-tree symlink cannot escape), and emitted search snippets plus content-derived result fields (`name`, `description`, `path`) pass through the configured scrubber; structural routing fields (`urn`, `project`, `category`) are left intact.

## See also

- [Mesh mailbox interim-state (PR #129 fold-in)](../reference/mesh-mailbox-interim-state.md)
- [Mesh CAS interim-state channels (PR #128 fold-in)](../reference/mesh-cas-interim-state.md)
- [Event wakeups](../operations/README.md)
- [Multi-agent teams](../teams/README.md)
- [Permission system](../permissions/README.md)
- [Important files tour](../reference/important-files.md)
- [Configuration reference](../configuration/README.md)

Previous: [Workspace Trust Gate & Platform Abstraction](trust-gate.md) | [Index](./README.md) | Next: [Bundled-Skill Installer](bundled-skill-installer.md)
