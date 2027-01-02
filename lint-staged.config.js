// Pre-commit gate. SECURITY (#473): commands are built WITHOUT interpolating
// staged filenames into shell strings. lint-staged appends (and escapes) the
// staged files itself when a command is a plain string, so a crafted
// filename on a malicious branch cannot execute shell metacharacters on the
// committer's machine at commit time.
//
// Per-package typecheck needs the package list, so those commands are returned
// as fixed strings with no filenames in them at all.
//
// `packages`, `relativeToRoot` and `typecheckCommands` are exported so their
// routing is pinned by scripts/lint-staged-config.test.mjs (#1356). The routing
// is easy to get wrong silently: a path shape lint-staged never sends, or a
// package missing from the list, just means "typecheck the whole tree" — the
// 16 s branch instead of the 4.7 s one.

export const packages = [
  "gateways/web",
  "gateways/feishu",
  "gateways/whatsapp",
  "gateways/telegram",
  "ts-ipc",
  "ui",
];

// Workspaces other packages typecheck against. A change confined to `ts-ipc`
// can still break a file the routing above never visits — all four gateways
// import `kervan-ipc` — so those keep the whole-tree check as well (#1356
// review). The gateways do not qualify: nothing imports them.
const DEPENDED_ON = new Set(["ts-ipc"]);

/** The repo root: this file sits in it. */
const ROOT = import.meta.dirname;

/**
 * `file` as a repo-root-relative POSIX path, or `null` when it is outside the
 * root.
 *
 * lint-staged hands a function task ABSOLUTE paths — it resolves them against
 * its cwd (`node_modules/lint-staged/lib/generateTasks.js`) — so matching on
 * `file.startsWith("ui/")` matched nothing at all and every commit paid for the
 * whole-tree typecheck (#1356 review).
 *
 * Both separators are normalized by hand rather than through
 * `path.isAbsolute`/`path.relative`, which are platform-bound: on Windows
 * `path.relative` returns backslashes, and on Linux a `C:\…` path is "relative"
 * with a backslash in it. A caller may hand us either shape on any platform.
 */
export function relativeToRoot(file, root = ROOT) {
  const normalized = file.replaceAll("\\", "/");
  const base = root.replaceAll("\\", "/").replace(/\/+$/, "");
  if (normalized === base) return null;
  if (normalized.startsWith(base + "/"))
    return normalized.slice(base.length + 1);
  // An absolute path outside the root is not ours to classify.
  if (/^([A-Za-z]:)?\//.test(normalized)) return null;
  const rel = normalized.replace(/^\.\//, "");
  return rel === "" || rel.startsWith("..") ? null : rel;
}

/** Returns the fixed typecheck commands for the affected packages (no filenames). */
export function typecheckCommands(filenames, { root = ROOT } = {}) {
  const relative = filenames.map((file) => relativeToRoot(file, root));
  const affected = new Set();
  for (const rel of relative) {
    if (rel === null) continue;
    for (const pkg of packages) {
      if (rel.startsWith(pkg + "/")) affected.add(pkg);
    }
  }
  const cmds = [...affected].map((pkg) => `npm run typecheck -w ${pkg}`);
  // Root-level TS files, a file outside the root, or no workspace match at all:
  // typecheck the whole tree. A file under a listed package needs that package's
  // check, plus the tree when the package is one others depend on.
  const unmatched = relative.some(
    (rel) => rel === null || !packages.some((pkg) => rel.startsWith(pkg + "/")),
  );
  if (unmatched || [...affected].some((pkg) => DEPENDED_ON.has(pkg))) {
    cmds.push("npm run typecheck");
  }
  // Nothing recognisable was staged: the whole tree is the safe default.
  if (cmds.length === 0) cmds.push("npm run typecheck");
  return cmds;
}

export default {
  "*.{js,jsx,mjs,cjs}": ["biome check --write --no-errors-on-unmatched"],
  "*.{json,md,yml,yaml}": ["biome format --write --no-errors-on-unmatched"],
  // Biome has no shell parser; shellcheck is the gate for .sh (#577).
  // A plain string command receives the staged paths from lint-staged's
  // argv builder, so a crafted filename cannot inject shell metacharacters.
  "*.sh": "shellcheck",
  // .ps1 is deliberately not formatted: Biome has no PowerShell parser and
  // no PowerShell linter is installed here, so running it through a wrong
  // parser would corrupt the script. It stays outside the format gate (#577).
  // Static strings receive staged paths safely via lint-staged's argv builder;
  // functions return whole-package/whole-crate commands with no filenames.
  "*.{ts,tsx}": [
    "biome check --write --no-errors-on-unmatched",
    (filenames) => typecheckCommands(filenames),
  ],
  "*.rs": [
    "rustfmt --edition 2021",
    () => [
      // `-D warnings` so this gate and `npm run lint` judge the crate by the
      // same rule. Without it a commit carrying a clippy warning passed the
      // hook and then failed `verify-all`, which teaches people to trust
      // neither.
      //
      // clippy above is already a type-check pass with these exact flags, so
      // the duplicate `check` invocation that used to follow it only repeated
      // the work (+29 s warm, measured). The `check` gate itself is unchanged
      // in `npm run check`, `verify-all` and CI (#1356).
      "cargo clippy --workspace --all-targets --all-features --locked -- -D warnings",
    ],
  ],
};
