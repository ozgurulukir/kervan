# Security Hardening

## Goal

Close the known security gaps in gateway authorization, secret handling,
and supply-chain scanning without changing runtime behavior for
legitimate users.

## Research Findings

- Tokens come from env/config (`TELEGRAM_BOT_TOKEN`, config.json) — good.
- whatsapp has allowlist (`allowlist.ts` + tests) and rate limiter;
  telegram reads `allowedChatIds` from config — **unverified what happens
  when the list is empty or missing** (fail-open risk).
- Baileys (whatsapp) stores plaintext session credentials under
  `~/.baoclaw/` — file permission hygiene unknown.
- No secret scanning anywhere in CI or pre-commit.

## Changes

1. **Telegram fail-closed check** (`baoclaw-telegram/src/gateway.ts`):
   if `allowedChatIds` is empty/missing → refuse to start with a clear
   error ("Cannot start because no chat allowlist is configured. To fix,
   set allowedChatIds in config.json."). Mirror whatsapp's `isAllowed`
   semantics.
2. **Feishu equivalent**: audit whether inbound messages are gated by any
   sender check; add one if absent (same fail-closed rule).
3. **Session file permissions**: after Baileys auth store writes, enforce
   `0700` on the credentials directory and `0600` on files; document in
   README.
4. **Secret scanning**:
   - Add `gitleaks` step to CI (docker image or action).
   - Add pre-commit hook (optional; CI-only is acceptable initially).
5. **Config file audit**: verify `~/.baoclaw/config.json` handling never
   logs token values (grep logger calls for token fields).

## Verification

1. Telegram gateway with empty `allowedChatIds` refuses to start with
   the documented message.
2. Message from non-allowlisted chat gets no response (manual test).
3. `ls -la ~/.baoclaw/...` shows expected permissions after fresh login.
4. gitleaks CI step green on history scan; test-detection: commit a fake
   key on a scratch branch → scanner catches it.

## Consequences

- Slightly stricter startup requirements (operators must configure
  allowlists) — intentional trade-off, fail-closed by design.
- No protocol or message-flow changes.
