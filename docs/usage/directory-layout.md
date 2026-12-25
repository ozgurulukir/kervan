# Directory Layout

[Home](../../README.md) > [usage](./README.md) > **Directory Layout**

## 7. Directory Layout

```
~/.kervan/
├── bin/
│   ├── kervan-core              # Rust daemon binary
│   └── kervan-team                  # Multi-agent team workbench & live cockpit
├── package.json                  # mini npm workspace root
├── package-lock.json
├── tsconfig.base.json
├── node_modules/                 # hoisted dependency tree (shared by all workspaces)
├── ts-ipc/                       # CLI source
├── gateways/                     # Gateway surfaces
│   ├── web/                      # Web gateway
│   ├── telegram/                 # Telegram gateway
│   ├── feishu/                   # Feishu gateway
│   └── whatsapp/                 # WhatsApp gateway
├── docs/                         # Documentation (USAGE.md and topic guides)
├── config.json                   # Configuration file (model_profiles)
├── memory.jsonl                  # Global long-term memory (single JSONL file)
└── sessions/                     # Session persistence
    ├── registry.json             # session index
    ├── <session-id>.json         # individual session state
    ├── <session-id>.jsonl        # transcript; compaction rewrites it, and the
    │                            #   maintenance pass bounds it to session_transcript_max_bytes
    └── archive/                  # sessions inactive > session_retention_days (default 7)
                                  #   moved here whole; not resumable; pruned after
                                  #   session_archive_max_days (default 30)
```

---

Previous: [Verifying the Daemon](verification.md) | [Index](./README.md) | Next: [Workspace Fleet Management](fleet-management.md)
