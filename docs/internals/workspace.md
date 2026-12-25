# Kervan Internals: How the Engine Works

[Home](../../README.md) > [internals](./README.md) > **Kervan Internals: How the Engine Works**

> Extracted from the root README — see [README.md](../../README.md) for the project overview.

This section describes the five core mechanisms that make Kervan tick: **Memory**, **Context**, **Evolution**, **System Prompt**, and **Model Fallback**. All are implemented in the Rust core engine (`kervan-core/src/engine/`).

## Rust workspace and the web gateway (#1229)

The root `Cargo.toml` declares the `kervan-core` and `kervan-web` members. It
owns the single `Cargo.lock`, the release profile (`panic = "abort"`,
`overflow-checks = true`), and the shared Clippy policy; `.cargo/config.toml`
keeps build output in `kervan-core/target/` so release artifacts and installers
keep their paths. `kervan-web` reuses the `kervan-core` library for shared
logging and state-root resolution: `brand_home` is the single authority for
"where kervan keeps its state", and the live data channel refuses every request
when no root resolves instead of falling back to the gateway cwd (#669).

The Axum gateway is split by responsibility: `cli.rs` parses `--host` /
`--port` (default `127.0.0.1:8080`), `banner.rs` renders the startup banner
with the token always `[REDACTED]` and a plaintext warning on non-loopback
binds, `identity.rs` logs the build/start identity and watches for source
modules newer than the running process, and `shutdown.rs` turns SIGINT/SIGTERM
into a bounded graceful drain. `server.rs` wires `/healthz`, `/api/auth`, the
`/ws` upgrade route (`ws_gateway.rs`) and a static fallback serving the
built `ui/dist` SolidJS bundle (`static_serve::resolve_ui_dir`:
`KERVAN_UI_DIST` override, repo `ui/dist`, state-root `web/ui`, then cwd
fallbacks; fails closed when none validates). `http_handlers.rs` owns the Host gate,
token/session auth, throttled refusals and security headers; `ws_gateway.rs`
runs `admit_upgrade` before the handshake, dispatches `rpc`/`mailbox` through
the fail-closed allowlists, and closes sockets with 1012 on shutdown so the
browser treats a restart as transient (#1235). Lifecycle and black-box tests
use ephemeral loopback ports and temp state roots and never touch `~/.kervan`.

The SmartUI channels are ported as standalone modules (#1232): `data_path.rs`
holds the deny-by-default `DATA_ALLOWED_FILES` allowlist, root containment and
symlink refusal; `data_channel.rs` parses snapshots (2 MiB cap, `tail` clamped
1..=1000) and replies over a `MessageSink`; `data_watch.rs` multiplexes
`notify` + `notify-debouncer-full` directory events onto per-connection bindings
capped at 64, with a one-shot rotation retry and drop-based teardown; and
`form_channel.rs` validates correlated form submissions, forwards the
`[smartui:form]` prompt through an injected submit callback and emits two acks.
Their wire behaviour is exercised in-process by `tests/ws_protocol.rs` and the
per-module tests; `tests/blackbox_conformance.rs` launches the compiled binary
and checks auth, cookies, CSP, static assets, WS upgrades, RPC allowlist and
the 1012 restart close over a real socket. Tests inject tempdir roots, sinks
and submit callbacks, so they never touch the operator's `~/.kervan`.

Since #1235 the Node/TS `gateways/web/src/server.ts` runtime is retired; the
SolidJS cutover (#1239) then retired the legacy `gateways/web/public/` tree. The
installed name stays `kervan-web` (no `-rs` alias): the installers replace or
remove the stale TS launcher at that path, and the tag release jobs ship the
Rust binary as the third release asset alongside `kervan-core` and
`kervan-team` (#1255; see [`RELEASE.md`](../operations/release-policy.md)). Deploy the
Rust binary through `scripts/install-binary.sh` (mode 0755, never group-writable)
and follow the SIGTERM verification steps in `deploy/systemd/README.md` (#808).

The shared frontend package lives in `ui/` (`kervan-ui`, SolidJS + Vite + strict
TypeScript + Vitest, #1236). Wire types are generated from the `kervan-web`
structs by `ts-rs`: `cargo run -p kervan-web --example export_ui_types` rewrites
`ui/src/protocol/generated.ts`, and `kervan-web/tests/ui_wire_types.rs` fails on
drift inside `cargo test --workspace` (CI and `npm run verify-all`).
`ui/src/transport/` defines the platform seam (`Transport` + `WebSocketTransport`)
with jittered reconnect and close-code parking, including `/quit`'s
`CLOSE_QUIT` (1000 + `Quit requested`) rule; `ui/src/vendor/` loads the same-origin
vendored bundles (marked/highlight.js/DOMPurify eagerly, mermaid/html2pdf lazily)
under `script-src 'self'` while its test keeps the SHA-256 manifest pin; and
`ui/src/styles/` carries the 13 migrated theme token blocks plus the theme
switcher. `npm run build:ui` emits static assets checked for inline scripts by
`ui/scripts/check-csp.mjs`; `verify-all` and CI's `ts-check` job run it, and the
transport tests cover both fake sockets and a real loopback WebSocket server
while `closeCodes.test.ts` checks the UI table against `public/closeCodes.js`
and the gateway's Rust constants.

---

Previous: [Fix-Loop Skills](../teams/fix-loop-skills.md) | [Index](./README.md) | Next: [Memory Mechanism](memory.md)
