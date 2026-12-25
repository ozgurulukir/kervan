# Desktop Shell Bridge

[Home](../../README.md) > [internals](./README.md) > **Desktop Shell Bridge**

## Desktop shell bridge (kervan-desktop, #1240)

`kervan-desktop` is a Tauri v2 Cargo workspace member that reuses — never
reimplements — the two seams the web gateway already owns: daemon discovery
(`kervan_web::discovery`, fixed socket + legacy meta scan) and the
`kervan_core::platform::ipc` transport (UDS on unix, named pipe on Windows).
`DaemonBridge::connect_discovered` splits the connection with
`IpcConnection::into_split`: one reader task forwards every inbound JSON-RPC
message (responses, notifications, server requests) into an mpsc channel that
a Tauri `Channel` forwarder streams to the webview, while outbound frames go
through the shared `Arc<Mutex<IpcWriter>>`. The bridge is Tauri-free so its
tests run hermetically against a fake daemon bound in a tempdir. The bundle
`version` in `tauri.conf.json` is the two-digit-year form of the workspace
CalVer (2026.12.2 → 26.12.2): WiX/MSI rejects a major component above 255,
so the full CalVer cannot be used there; `release-sync-version.sh` derives and
stamps this file alongside `kervan-desktop/Cargo.toml` and `Cargo.lock`.

Least privilege is enforced in two layers: `build.rs` allowlists exactly four
commands (`daemon_connect`, `daemon_send`, `daemon_close`, `daemon_status`) via
`AppManifest`, and `capabilities/default.json` grants the main window an empty
permission set — no core, fs, shell, dialog, or HTTP permissions, and no
plugins at all. All state paths resolve through `kervan_core::brand_home`
(window bounds at `state_path("desktop-window.json")`; the empty sentinel reads
and writes nothing). No Ed25519 material ever enters the webview: the bridge
carries only JSON-RPC frames.

On the TypeScript side, `ui/src/transport/tauriTransport.ts` implements the
shared `Transport` interface over those commands and
`ui/src/transport/createTransport.ts` is the single selection point (Tauri
webview → `TauriTransport`, browser → `WebSocketTransport`); `@tauri-apps/api`
is imported lazily so the web bundle and node tests never touch Tauri internals
at load time. Outbound `type`-addressed frames map to JSON-RPC `method`, and
inbound notifications borrow their `method` as the frame `type`, keeping one
frame contract above the seam.

Chat and panels speak the web gateway's dialect (`{action: …}` out,
`{type: …}` in), so the desktop transports wear a translation layer
(`ui/src/transport/gatewayProtocol.ts` + `gatewayActions.ts`): every
bridge connection first runs the daemon's `initialize` handshake with
its own cwd/session, synthesizes the browser `init` frame, filters
`stream/event` notifications by `client_id`, and routes
abort/permission RPCs over a dedicated control connection (the daemon's
per-connection loop is serial). The Rust bridge demuxes by
`connection_id` — one `DaemonBridge` slot per tab (plus control and
trust-grant slots) — so tabs never replace each other's sessions; the
singleton panel transport and the home/default tabs use the home
session. A structured `workspace_untrusted` refusal surfaces the same
trust card as the web gateway, with the grant running over a fresh
home-session connection. Known desktop gaps versus the web gateway:
SmartUI live-data file watches (no filesystem watch seam in the
bridge; `data` actions answer with an error frame), gateway-side slash
command interception (prompts pass through to the daemon), mailbox
result normalization, and the turn registry's detached/orphan caps.

Previous: [Fixture Schedule & Template Confinement](fixture-schedule.md) | [Index](./README.md) | Next: [SmartUI — In-Chat Rich UI (Web Gateway)](../smartui/overview.md)
