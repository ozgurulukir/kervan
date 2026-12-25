# Configuring Models

[Home](../../README.md) > [usage](./README.md) > **Configuring Models**

## 2. Configuring Models (~/.kervan/config.json)

### 2.1 Interactive setup (recommended): `kervan init`

`kervan init` walks you through provider setup in under a minute:

1. **Pick a provider preset** — Anthropic, OpenAI, OpenRouter, Zhipu GLM, DeepSeek, OpenCode Go (subscription gateway, OpenAI-compatible), Ollama (local), or a custom Anthropic-/OpenAI-compatible endpoint. API keys already present in the environment (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`) are detected and offered for reuse.
2. **Base URL / model / context window** — prefilled from the preset; press Enter to accept.
3. **API key** — entered with echo disabled, or reuse the detected environment key.
4. **Verify before save** — a free authenticated metadata call (`GET /v1/models`, no billable completion) checks the endpoint and key. On failure you can retry, save anyway, or cancel; a failed verification never overwrites the existing primary profile.
5. **Atomic save** — the profile is merged into `~/.kervan/config.json` (written atomically, `0600`), set as primary, and the legacy mirror fields stay in sync.

Non-interactive (scripted) setup uses the same flow with flags:

```bash
# Interactive wizard
kervan init

# Scripted: GLM via the Anthropic-compatible endpoint, verified before save
kervan init --preset glm --profile glm52 --model glm-5.2 \
  --base-url https://open.bigmodel.cn/api/anthropic \
  --api-key "$GLM_API_KEY"

# Abort without saving when verification fails
kervan init --preset openrouter --model anthropic/claude-sonnet-4.5 \
  --api-key "$OPENROUTER_API_KEY" --strict-probe

# Local Ollama needs no key
kervan init --preset ollama --model llama3.1 --no-probe
```

`kervan doctor --probe` re-runs the same verification against the saved primary profile anytime.

### 2.2 Manual configuration

Edit `~/.kervan/config.json` using the `model_profiles` table (primary/fallback models can mix `api_type`):

```json
{
  "model_profiles": {
    "glm52": {
      "model": "glm-5.2",
      "api_type": "anthropic",
      "api_key": "your-key-here",
      "base_url": "https://open.bigmodel.cn/api/anthropic",
      "context_window": 1000000,
      "auto_compact_threshold_ratio": 0.85
    },
    "ds": {
      "model": "deepseek-chat",
      "api_type": "openai",
      "api_key": "your-ds-key",
      "base_url": "https://api.deepseek.com",
      "context_window": 64000
    }
  },
  "primary_profile": "glm52",
  "fallback_profiles": ["ds"]
}
```

**The old format** (`model` + `fallback_models` string array) is still supported and migrated automatically at startup.

API key precedence: `model_profiles.*.api_key` > environment variables (`ANTHROPIC_API_KEY` / `OPENAI_API_KEY`).

### Live Configuration Hot-Reload & Mutation

Configuration can be dynamically reloaded or modified at runtime without restarting the daemon:

- `/config` — View current running configuration (credentials automatically masked).
- `/config reload` — Re-read `~/.kervan/config.json` from disk, syncing defaults for **new** sessions, concurrency limits, and operational knobs without gateway disconnects (already-live sessions keep their own active model until switched with `/model` or `kervan model set`). The CLI form `kervan config reload` sends the same IPC without opening a session, so it also works in an untrusted or moved workspace (see [Workspace Trust](daemon.md#workspace-trust-kervan-trust)).
- `/config set <key> <value> [--confirm]` — Atomically mutate a configuration key on disk and in memory (e.g. `/config set max_parallel_tools 12`). Privileged keys (`permissions.*`, `network.*`, `wake.webhook_bind`, `teams.tool_permissions`, `bash_env_allowlist`) require `--confirm`. **CLI-only** — gateway chat surfaces (Telegram/WhatsApp/Feishu/Web) expose `/config` `reload`/`show` only, never mutation.
- **Shell tool environment** — On Unix the `Shell` tool (aliases `Bash`/`sh`/`pwsh`) spawns `/bin/bash -c`; on Windows it spawns `pwsh -NoProfile -NonInteractive -Command`. Children start with an environment rebuilt from an allowlist (`PATH`, `HOME`, `USER`, `SHELL`, `TERM`, `LANG`, `LC_*`, `XDG_*`, toolchain homes, plus Windows system/profile variables such as `SYSTEMROOT`, `USERPROFILE`, `TEMP`, `TMP`, `PATHEXT`, `COMSPEC`, `APPDATA`, `LOCALAPPDATA`, and `PSMODULEPATH` on Windows; matching is case-insensitive on Windows). A variable Kervan has never heard of is **not** inherited, so a `CFLAGS`/`RUSTFLAGS`-driven build that worked before can fail inside the Shell tool. Add the names you need, effective immediately and without a restart:

  ```text
  /config set bash_env_allowlist '["CC","CFLAGS","RUSTFLAGS"]' --confirm
  ```

  Credential and loader names (`*_API_KEY`, `*_TOKEN`, `SSH_AUTH_SOCK`, `KUBECONFIG`, `LD_PRELOAD`, `BASH_ENV`) can never be re-enabled; point the tool at its own config instead (e.g. `~/.kube/config` for `kubectl`). The daemon prints a startup warning naming any build variable that is set but will not be inherited — it goes to systemd's journal (`journalctl --user -u kervan.service`) when systemd-managed, or `<state root>/logs/daemon.log` when detached.

---

Previous: [Kervan Usage Guide](installation.md) | [Index](./README.md) | Next: [Running the Daemon](daemon.md)
