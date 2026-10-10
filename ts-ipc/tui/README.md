# baoclaw-tui ⚠️ FROZEN

> **Status: retired from maintenance as of 2026-10-10.**

This terminal chat client (ink + react) is **frozen** — it still runs (`make tui`
or `baoclaw-tui`), but it is no longer maintained:

- Excluded from the default test suite (`npm run test:tui` runs it explicitly)
- Excluded from `tsconfig.json` typecheck
- Daemon protocol / shared-type changes are **not** propagated here anymore
- Dependency updates (ink, react) are not tracked

## Why

The web gateway (`gateways/web`, including the SmartUI rich-message layer) and
the Telegram gateway are the maintained interaction surfaces. Keeping a third
rendering client in sync with every protocol evolution was not worth the
maintenance cost, and the TUI had no active users.

## Drop trigger

If this client is still unused by **2027-01-10**, the plan is to delete the
folder together with the `ink`/`react` dependencies, the `Makefile` target, and
the `install.sh` launcher. Git history preserves everything until then.

## Related but separate

`baoclaw-core/src/engine/team/tui_navigator/` (the bao-team time-travel
cockpit, Plan 14) is an independent, **actively maintained** Rust component.
It shares nothing with this folder despite the similar name.
