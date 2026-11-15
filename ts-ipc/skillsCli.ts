/**
 * `kervan skills` — CLI passthrough to the Rust subcommand (#386).
 *
 * `skills` is a **local filesystem scan / installer**, not daemon state: it
 * walks the skill roots, reads frontmatter and (for `install`) writes files.
 * Sending it through the daemon as a prompt — which is what happened while
 * `cli.ts` had no `skills` dispatch — cost a model call and answered from
 * context instead of scanning, which is exactly the confusing failure mode
 * #386 reports.
 *
 * So this is a passthrough, not an RPC: argv goes to `$KERVAN_CORE_BIN skills …`
 * verbatim (the binary already implements `status` and `install`; `install.sh`
 * calls it the same way), the child's stdout/stderr are inherited so warnings
 * stay on stderr and `--json` stays pure on stdout, and the child's exit code
 * becomes ours so a failed `skills install` stays a failure.
 *
 * Not to be confused with the in-session `/skills` slash command
 * (`cli/commandTable.ts`), which lists the skills already loaded into the
 * current session. That surface is untouched.
 */
import { spawnSync } from "child_process";
import { FG_RED, RESET } from "./colors.js";

/** The subset of `spawnSync`'s result this passthrough needs. */
export interface SkillsSpawnOutcome {
  status: number | null;
  error?: Error;
}

/** Injectable process seam, so the dispatch is testable without a binary. */
export type SkillsSpawnFn = (
  command: string,
  args: readonly string[],
  options: { stdio: "inherit" },
) => SkillsSpawnOutcome;

const defaultSpawn: SkillsSpawnFn = (command, args, options) =>
  spawnSync(command, [...args], options);

/**
 * argv handed to the Rust core: the literal `skills` subcommand followed by the
 * operator's arguments, **verbatim** — no reordering, no filtering, so
 * `--json`, `--cwd <path>`, `--bundled`, `--source <dir>` and `--force` all
 * arrive exactly as typed.
 */
export function skillsArgv(args: readonly string[]): string[] {
  return ["skills", ...args];
}

/**
 * Run `kervan-core skills …` and return its exit code.
 *
 * 1 when the binary could not be run at all (missing/unbuilt) or died without
 * an exit status, so callers never mistake "never ran" for success.
 */
export function runSkillsCommand(
  args: readonly string[],
  binaryPath: string,
  spawn: SkillsSpawnFn = defaultSpawn,
): number {
  const res = spawn(binaryPath, skillsArgv(args), { stdio: "inherit" });
  if (res.error) {
    console.error(
      `${FG_RED}❌ Could not run the kervan-core binary at '${binaryPath}': ${res.error.message}${RESET}\n` +
        `Build it with: cargo build --release (inside kervan-core/)`,
    );
    return 1;
  }
  if (res.status === null) {
    console.error(
      `${FG_RED}❌ The kervan-core binary at '${binaryPath}' ended without an exit status${RESET}`,
    );
    return 1;
  }
  return res.status;
}
