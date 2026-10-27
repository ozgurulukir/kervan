# Security Policy

Kervan is a personal coding-agent platform: a Rust daemon and CLI (`kervan-core`)
with chat-surface gateways (Telegram, Feishu, WhatsApp, Web) built on a shared
TypeScript IPC library (`ts-ipc`). If you run it, it holds real credentials
(model API keys, chat tokens) and can execute tools on your machine — so
security reports are taken seriously.

## Supported Versions

| Version | Supported |
| ------- | --------- |
| 3.0.x   | ✅        |
| < 3.0   | ❌        |

Security fixes land on `master` and are released as patch versions of the
current minor line. There are no long-term support branches.

## Reporting a Vulnerability

**Please do not open a public issue for a security report.**

Use one of these channels instead:

1. **GitHub private vulnerability reporting** (preferred):
   <https://github.com/ozgurulukir/kervan/security/advisories/new>
2. **Email**: `ozgur.ulukir@gmail.com` (please put "Kervan security" in the
   subject line).

When reporting, please include:

- The version or commit you tested against (`kervan-core --version`, or the
  commit hash).
- A description of the issue and its suspected impact.
- Steps or a minimal reproduction (config snippets are fine — redact real
  credentials).

## Scope

In scope:

- `kervan-core` daemon: agent query loop, tool execution, permission gates,
  Unix-socket IPC router, cognitive memory store, asset catalog.
- Fleet Mesh: Ed25519 sovereign identity, Noise XX transport, LAN discovery
  and pairing, multi-stream router, distributed consent gate.
- Gateways and surfaces: Telegram, Feishu, WhatsApp, Web gateways, the
  `ts-ipc` IPC library, CLI and TUI.
- Credential handling: secret redaction on the wire, in telemetry, and in
  stored transcripts.

Out of scope:

- Vulnerabilities in third-party dependencies that have no Kervan-specific
  impact (report those upstream; dependency alerts are tracked in-repo).
- Reports from running an instance you do not own, or any testing that is
  destructive to other people's systems or data.
- The tool-use agent intentionally performing actions the operator's own
  permission configuration already allows.

## Expectations

This is a personal project maintained in spare time. Reports are read and
triaged as quickly as possible, but there is **no SLA and no bug bounty**.
Credit is gladly given in the fix commit or advisory if you want it.

The repository's recorded security-audit dispositions (what was found, fixed,
or accepted as risk) are documented in
[`docs/SECURITY_FINDINGS_DISPOSITION.md`](docs/SECURITY_FINDINGS_DISPOSITION.md).
