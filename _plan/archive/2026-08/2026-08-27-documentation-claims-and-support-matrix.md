# Documentation: Claims and Support Matrix

## Goal

Make README promises match verified behavior and clearly distinguish stable and experimental features.

## Scope

- Audit every feature claim against code, tests, and supported clients.
- Mark heuristic, optional, best-effort, and experimental behavior.
- Replace “learns”, “secure”, “automatic”, and “real-time” claims where evidence is weaker.
- Add a support matrix for CLI, Telegram, WhatsApp, Feishu, Linux, macOS, and WSL.

## Verification

1. Every README feature links to a command, module, or test.
2. Unsupported platforms and client-specific limitations are visible.
3. Examples use placeholders and cannot be mistaken for real credentials.
4. Version, socket, configuration, and threshold values match source code.

## Risks

More cautious wording may reduce marketing impact but improves user expectations and support quality.

## Deviation

- The README is bilingual and very large; the verified support matrix and
  corrected English claims were added first. The parallel Chinese feature list
  still needs a dedicated translation pass to keep both sections synchronized.
- Feature links use source/test paths where stable, while provider behavior and
  native Windows IPC remain explicitly limited rather than presented as fully
  verified capabilities.
