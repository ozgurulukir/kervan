# Reliability: Daemon and IPC Lifecycle

## Goal

Make daemon startup, reconnect, restart, and concurrent client behavior predictable.

## Scope

- Test fixed-socket discovery, cwd-hash fallback, stale sockets, and version mismatch.
- Cover concurrent CLI and gateway clients with independent project sessions.
- Define request timeout, cancellation, disconnect, and reconnect behavior.
- Add health/status diagnostics without exposing prompt or credential data.

## Verification

1. Restarting the daemon preserves resumable sessions.
2. Stale sockets are detected and recovered without deleting another live socket.
3. Client disconnect cancels or safely detaches work according to policy.
4. Concurrent requests do not cross project/session boundaries.

## Risks

Socket semantics and process cleanup need validation on every supported platform.

## Deviation

- Fixed-socket discovery, cwd-hash fallback, session persistence, reconnect
  handling, and health metadata already existed in the repository, so this
  implementation preserved those paths and added regression coverage rather
  than replacing them.
- `IpcServer::bind` now probes an existing socket before removing it: a live
  socket returns `AddrInUse`, while a refused/stale socket is safely removed.
- Cross-platform socket behavior remains platform-dependent; the new lifecycle
  test runs on Unix and Windows named-pipe behavior is not covered by this
  Unix-domain-socket implementation.
