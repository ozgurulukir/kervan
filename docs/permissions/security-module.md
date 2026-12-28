# Security Module

[Home](../../README.md) > [permissions](./README.md) > **Security Module**

## 7. Security Module — Dangerous Command Blocking

**File**: `kervan-core/src/engine/security.rs`

The Security module provides three additional layers of protection (independent of PermissionManager):

### 7.1 Dangerous command blocking — `check_dangerous_command()`

`check_dangerous_command()` in `kervan-core/src/engine/security.rs` applies a
`tree-sitter-bash` parse gate and word-only AST pass ahead of the text rule
sets (see the security section of `INTERNALS.md`). Terminated heredoc bodies are
stripped before splitting (via `shell_usage::strip_heredocs_for_security`,
including inside command substitutions) so body text never becomes a phantom
command; an unterminated heredoc is left intact so the checks fail closed, and
redirects or commands outside the body are still checked. The AST layer falls
back to the text checker on any parse error (`root_node().has_error()`),
unsupported named node, or dynamic shell word (globs, brace/parameter
expansion, escapes), so it never approves a command on its own; a committed
127-command verdict census asserts zero verdict changes. The PowerShell rules
share the same parse gate (`tree-sitter-powershell`): word-only cmdlet
sequences are judged on command/parameter nodes, and here-string bodies
(`@'…'@`, `@"…"@`) are stripped as string literals before splitting —
`$(…)` subexpressions inside an expandable here-string are re-emitted and
still checked (quote-aware, including nested subexpressions), comments are
dropped so a fake opener inside one cannot hide the code after it, and an
unterminated here-string is left intact.

- **POSIX rules** (`engine/security.rs`) — recursive root/home `rm -rf`, fork
  bombs, `dd` and redirects to block devices, `mkfs`, world-writable `/`,
  overwrites of protected auth files, `shutdown`/`reboot`/`poweroff`/`halt`,
  and command strings carried by `-c`/`eval` and stdin pipes into interpreters.
- **PowerShell rules** (`engine/security/powershell.rs`) — dispatched when
  `cfg!(windows)` or on an explicit `pwsh`/`powershell` invocation on any
  platform. Resolves `Remove-Item` aliases (`rm`, `ri`, `rd`, `rmdir`, `del`,
  `erase`) case-insensitively and blocks recursive deletes of drive roots,
  `$HOME`, `$env:SystemRoot`, `C:\Users*`, and registry hives; `Format-Volume`,
  `Clear-Disk`, `Initialize-Disk`, `Remove-Partition`; `diskpart`;
  `cmd /c rd /s /q` and `cmd /c del /f /s /q` on a drive root; `Stop-Computer`,
  `Restart-Computer`, `shutdown`; and destructive `bcdedit` subcommands.

### 7.2 SSRF protection — `net_guard`

Outbound fetch SSRF protection lives in `kervan-core/src/net_guard.rs` (shared by `WebFetchTool`, template URL import, and image download): only `http(s)` URLs without embedded credentials are fetchable, hosts resolving into loopback/private/link-local/reserved ranges — including IPv6 transition prefixes wrapping an IPv4 address (6to4, NAT64, Teredo) — are rejected, every redirect hop is re-validated, and response bodies are streamed under a byte cap. See the "Outbound Fetch SSRF Guard" section in `INTERNALS.md`.

### 7.3 Memory content validation — `validate_memory_content()`

Detects the following and refuses to write to long-term memory:

- **Credential leaks**: `sk-*`, `ghp_*`, `AKIA*`, `xox[bpas]-*`, `Bearer *`
- **Invisible Unicode**: zero-width space `\u200B`, BOM `\uFEFF`, RTL override `\u202E`, etc.
- **Prompt injection**: phrases like "ignore previous instructions"

---

Previous: [Built-in Guards](guards.md) | [Index](./README.md) | Next: [Full Permission Check Flow](check-flow.md)
