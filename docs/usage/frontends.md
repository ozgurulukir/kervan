# Starting Each Frontend

[Home](../../README.md) > [usage](./README.md) > **Starting Each Frontend**

## Contents

- [4. Starting Each Frontend](#4-starting-each-frontend)
- [1. CLI (terminal chat, most common)](#1-cli-terminal-chat-most-common)
- [2. Web (browser chat)](#2-web-browser-chat)
- [3. Telegram Bot](#3-telegram-bot)
- [4. Feishu Bot](#4-feishu-bot)
- [5. WhatsApp](#5-whatsapp)

## 4. Starting Each Frontend

> **All frontends share the same daemon.** No matter which frontend you send messages from, they all go through the same IPC and see the same sessions.

### 1. CLI (terminal chat, most common)

```bash
kervan                  # connects to the daemon by default (auto-forks if not running)
kervan --sandbox docker # Docker sandbox mode
kervan --think          # enable extended thinking
kervan --vim            # Vim mode
kervan --debug          # debug mode
```

**Exit**: type `/exit` or press `Ctrl+C`

### 2. Web (browser chat)

```bash
kervan-web              # defaults to http://localhost:8080
kervan-web --port 9090  # custom port
```

Open `http://localhost:8080` in your browser. **Exit**: `Ctrl+C`

### 3. Telegram Bot

```bash
kervan-telegram         # long-running process that listens for Telegram updates
```

**Prerequisite**: `telegram.token` is configured in `~/.kervan/config.json`.
**Optional egress proxy**: set `telegram.proxy` in `~/.kervan/config.json` to route
ALL Telegram traffic (Bot API and file downloads) through a proxy. Supported proxy
URLs: `http://`, `https://`, `socks5://`, `socks5h://` (credentials may be embedded).
Without the knob the standard `HTTPS_PROXY`/`https_proxy` environment variables apply
(honoring `NO_PROXY` for `api.telegram.org`); with neither, the gateway connects
directly. A malformed proxy URL stops the gateway at startup with an actionable error.
**Exit**: `Ctrl+C`

### 4. Feishu Bot

```bash
kervan-feishu           # long-running process that listens for Feishu events
```

**Prerequisite**: Feishu app credentials are configured.
**Exit**: `Ctrl+C`

### 5. WhatsApp

```bash
kervan-whatsapp         # long-running process
```

**Prerequisite**: `whatsapp.phoneNumber` is configured in `~/.kervan/config.json`.
**Exit**: `Ctrl+C`

---

Previous: [Running the Daemon](daemon.md) | [Index](./README.md) | Next: [Useful Slash Commands](slash-commands.md)
