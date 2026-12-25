# Runtime Observability

[Home](../../README.md) > [internals](./README.md) > **Runtime Observability**

## Runtime observability: `sessionsList`, `health`, crash artifacts (#776/#777/#807)

`kervan-core/src/engine/session_snapshot.rs` is the single sampling point for
both new RPCs. `sample()` snapshots `SessionRegistry::live_sessions()` once per
call; `sessionsList` asks for per-session rows (cwd/model from the engine,
`turn_busy` sampled last, like `session.info`), while `health` asks for
aggregate counts only and never waits on an engine read: models come from the
non-blocking `try_engine_read()`, including the model attached to a newly
recorded stall, so `kervan diag` renders it even while a turn holds
`engine_write()`. Field names mirror `session.info` so the two surfaces use one
vocabulary.

`sessionsList` is strictly read-only and post-handshake: its rows carry
per-session cwd/model, so it must not bypass the workspace trust gate. It calls
`SessionRegistry::list_persisted_sessions()` to merge on-disk entries, bounded
to the newest `MAX_PERSISTED_SESSIONS`; live rows always win over their
persisted snapshot. `kervan sessions [--json]` is the CLI surface.

`health` is served **pre-handshake** through the `RecoveryRpc` allowlist in
`src/recovery.rs`, alongside `config.reload`, so it answers when the session
path is wedged. The payload is daemon-wide counts (uptime, version, live session
and attached-client counts), the retention counters, the stall ring and the
crash summary below — no cwd, session messages or config. It does carry models,
sampled without waiting on the engine: `session_models` lists per-session
id/kind/model/`turn_busy` snapshots, and each stall incident records the model
observed when it crossed the threshold. The crash message is the
already-scrubbed first line of a panic this uid's own process wrote, so the
allowlist argument in `recovery.rs` still holds.
The daemon-wide reload rate limiter applies only to `config.reload`, so health
polling cannot starve the trust-gate remedy.

Both payloads also carry a `schedulers` block (#1105) sampled from the
stateful kit handles at the daemon paths: cron job/enabled counts, in-flight
runs and the age of the most recent enabled fire (`last_fire_age_secs`, null
until one fires), wake lifetime fired/skipped totals, running background
tasks with the oldest running age, and live team runs with their running-agent
count. Every probe reads existing counters under at most two short locks,
taken in sequence — cron's two mutexes, the teams' two separate read-lock
passes (not one atomic snapshot), tasks' one read pass, and wake's lock-free
atomics; nothing new is stored, and an unwired handle reports
zeros, so the block is always present. It is the same local-IPC trust class as
`sessionsList` — aggregate counters only, no job prompts or task results.

Previous: [Bundled-Skill Installer](bundled-skill-installer.md) | [Index](./README.md) | Next: [Session-Registry Retention](session-registry-retention.md)
