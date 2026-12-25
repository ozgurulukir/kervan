# Gateway Prompt Behavior

[Home](../../README.md) > [permissions](./README.md) > **Gateway Prompt Behavior**

## Gateway prompt behavior

Non-CLI channels answer Ask prompts in-channel, all via the
`permissionResponse` RPC over a control connection:

- **Telegram** — HTML prompt with inline buttons (Allow / Always / Deny);
  text replies `y|yes|allow`, `a|always`, `n|no|deny` also accepted.
- **Feishu** — interactive card sent via `lark-cli` (button clicks arrive as
  `card.action.trigger` events); falls back to plain-text keyword replies when
  the installed lark-cli cannot send cards.
- **WhatsApp** — `yes`/`no` text replies; the pending request auto-expires and
  denies after 60 seconds.
- **Web** — in-browser dialog.
- **CLI** — inline `y/a/n` prompt on the main readline interface.

## See also

- [Multi-agent teams](../teams/README.md)
- [Configuration reference](../configuration/README.md)
- [Engine internals](../internals/README.md)
- [Usage guide](../usage/README.md)

Previous: [Cross-Node Consent Gate](consent-gate.md) | [Index](./README.md) | Next: [Multi-Agent Team Orchestration (kervan-team)](../teams/overview.md)
