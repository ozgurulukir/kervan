# Test Matrix: Platforms and Load

## Goal

Establish confidence across supported platforms, clients, and realistic workloads.

## Scope

- Test Linux, macOS, and Windows/WSL installation and socket behavior.
- Exercise multiple clients, long streams, large documents, API errors, and cancellation.
- Add restart/resume, cron persistence, and concurrent-session scenarios.
- Record runtime, memory, file-descriptor, and child-process limits.

## Verification

1. Clean-machine installation and smoke tests pass per supported platform.
2. Long-running tests complete without unbounded memory or process growth.
3. 429, 5xx, timeout, and context-overflow recovery is deterministic.
4. Test artifacts include versions, platform, and configuration context.

## Risks

CI cannot perfectly reproduce desktop gateway behavior; supplement it with documented manual smoke tests.

## Deviation

- Added a Linux/macOS Rust smoke matrix with platform, architecture, Rust, and
  Cargo metadata artifacts. Windows is not included in the compile matrix
  because the current daemon/IPC implementation uses Unix sockets without a
  Windows transport; claiming Windows CI coverage would be misleading.
- Existing cancellation, cron persistence, IPC concurrency, and gateway suites
  remain the deterministic workload coverage; no unbounded synthetic load test
  was added because the project has no stable benchmark harness or resource
  budget contract to assert against.
- Real provider gateways, API 429/5xx responses, and desktop installation are
  documented manual smoke-test responsibilities because CI has no credentials
  and cannot reproduce provider desktop behavior safely.
