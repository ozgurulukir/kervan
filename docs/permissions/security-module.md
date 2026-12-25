# Security Module

[Home](../../README.md) > [permissions](./README.md) > **Security Module**

## 7. Security Module — Dangerous Command Blocking

**File**: `kervan-core/src/engine/security.rs`

The Security module provides three additional layers of protection (independent of PermissionManager):

### 7.1 Dangerous command blocking — `check_dangerous_command()`

A hardcoded blocklist of dangerous commands (substring match, case-insensitive):

- `rm -rf /*` / `rm -rf /` — recursive root deletion
- `:(){ :|:& };:` — fork bomb
- `dd if=` / `of=/dev/sd*` — block device writes
- `mkfs` — filesystem formatting
- `chmod 777 /` / `chmod -r 777 /` — world-writable root
- `> /etc/passwd` / `> /etc/shadow` — overwrite auth files
- `shutdown` / `reboot` / `poweroff` / `halt` — system power operations
- `> /dev/sda*` / `> /dev/nvme*` — direct block device writes

### 7.2 SSRF protection — `net_guard`

Outbound fetch SSRF protection lives in `kervan-core/src/net_guard.rs` (shared by `WebFetchTool`, template URL import, and image download): only `http(s)` URLs without embedded credentials are fetchable, hosts resolving into loopback/private/link-local/reserved ranges — including IPv6 transition prefixes wrapping an IPv4 address (6to4, NAT64, Teredo) — are rejected, every redirect hop is re-validated, and response bodies are streamed under a byte cap. See the "Outbound Fetch SSRF Guard" section in `INTERNALS.md`.

### 7.3 Memory content validation — `validate_memory_content()`

Detects the following and refuses to write to long-term memory:

- **Credential leaks**: `sk-*`, `ghp_*`, `AKIA*`, `xox[bpas]-*`, `Bearer *`
- **Invisible Unicode**: zero-width space `\u200B`, BOM `\uFEFF`, RTL override `\u202E`, etc.
- **Prompt injection**: phrases like "ignore previous instructions"

---

Previous: [Built-in Guards](guards.md) | [Index](./README.md) | Next: [Full Permission Check Flow](check-flow.md)
