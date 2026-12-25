# Main Configuration

[Home](../../README.md) > [configuration](./README.md) > **Main Configuration**

## `~/.kervan/config.json` — Main Configuration

The recommended format uses **named model profiles** — each profile carries its
own API key, base URL, and context window:

```json
{
  "model_profiles": {
    "glm52": {
      "model": "glm-5.2",
      "api_type": "anthropic",
      "api_key": "sk-...",
      "base_url": "https://open.bigmodel.cn/api/anthropic",
      "context_window": 1000000
    },
    "haiku": {
      "model": "claude-3-5-haiku-20241022",
      "api_type": "anthropic",
      "api_key": "sk-ant-..."
    }
  },
  "primary_profile": "glm52",
  "fallback_profiles": ["haiku"],
  "telegram": {
    "token": "<telegram-bot-token>",
    "allowedChatIds": [12345678]
  },
  "feishu": {
    "allowedChatIds": ["oc_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"],
    "allowedUserIds": ["ou_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"]
  },
  "permissions": {}
}
```

**A section you never wrote is not a decision — fresh installs vs. existing configs.** When `~/.kervan/config.json` does not exist yet, initial creation (`kervan-core` and `kervan init`) seeds `"trust_gate": { "enabled": true }` so fresh installs fail closed (#890). On any existing file that omits `trust_gate`, `#[serde(default)]` deserializes `enabled: false` (shadow mode) and preserves `false` across saves so upgrades never break existing automation. `trust_gate.enabled` is registered as a privileged global-only key (`config.set` requires `confirm: true`), while `trust_gate.trusted_workspaces` is managed via `kervan trust add|revoke` or the web trust card. `kervan trust list|add|revoke` prints `config: <path>` on every run, and `kervan doctor` reports the `Trust Gate` state **of the config file it reads**, warning when the running daemon uses a different config path (reported by `health.config_path`); see `SECURITY.md` for what shadow mode does and does not cover. Daemon-side mutations (`config.set`/`config.reload`, `trust.add`/`trust.revoke`, `telemetry.setEnabled`) always read and write the daemon's own startup config path (`--config` > `KERVAN_CONFIG_PATH` > state root), never a freshly re-resolved default (#942). An existing global config file that is corrupt (invalid JSON) or unreadable fails loud instead of silently downgrading: startup loaders log an error and fall back to the fail-closed fresh defaults (`trust_gate.enabled: true`, like a missing file — never the trust-disabled serde default), while read-modify-write paths (`config.set`, permission persistence, `trust add|revoke`) return an error and leave the corrupt file untouched for manual repair (#1182). A missing file is unchanged: it still seeds the fresh defaults.

Previous: [Configuration Reference](layout-and-policies.md) | [Index](./README.md) | Next: [Provider Onboarding](provider-onboarding.md)
