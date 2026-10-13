# Security: Sandbox and Input Boundaries

## Goal

Reduce host-impact risk from shell, file, document, and generated-skill inputs.

## Scope

- Audit Bash, file, document, and skill paths for traversal and symlink escapes.
- Define sandbox capability levels: isolated, restricted, and direct.
- Make direct execution explicit and require configuration for it.
- Add limits for file size, extracted text, output, runtime, and child processes.

## Verification

1. Traversal, symlink, oversized-file, and command-injection tests fail closed.
2. Sandbox backend selection and fallback are visible in diagnostics.
3. Interrupted commands do not leave child processes running.
4. No credentials appear in errors, logs, or generated training data.

## Risks

Sandbox support differs by operating system; unsupported isolation must be reported rather than implied.

## Deviation

- Existing Bash execution uses `wait_with_output()`, which buffers process output
  before returning it. A hard pre-allocation output cap requires a streaming
  reader redesign, so this implementation caps returned stdout/stderr at 1 MiB
  but does not yet cap peak buffering memory.
- Process-group cleanup for grandchildren is not implemented; `kill_on_drop` now
  terminates the direct child on timeout or cancellation, while descendant
  cleanup remains a follow-up.
- The existing tool architecture does not expose one shared input-limit policy;
  limits are enforced at each file/document/skill boundary and the executor's
  existing result truncation remains the final output guard.
- Direct Bash execution remains available for compatibility through
  `BashTool::new()` and `--sandbox none`; the CLI reports the selected backend,
  but making direct mode opt-in by configuration would require a breaking
  startup/configuration change and is left as a follow-up.
