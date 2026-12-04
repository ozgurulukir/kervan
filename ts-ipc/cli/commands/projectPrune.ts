import { DIM, FG_GREEN, FG_RED, RESET } from "../../colors.js";
import type { CliContext } from "../types.js";
import type { ProjectListItem } from "./project.js";

/** Unregister every workspace the daemon reports as unopenable (#869). */
export async function pruneProjects(ctx: CliContext): Promise<void> {
  ctx.startSpinner("Pruning unopenable projects...");
  try {
    const result = (await ctx.client.call("projectsList")) as {
      projects: ProjectListItem[];
    };
    const dead = result.projects.filter((p) => p.exists === false);
    let removed = 0;
    const failed: string[] = [];
    for (const project of dead) {
      try {
        await ctx.client.call("projectsRemove", {
          id_prefix: project.id,
        });
        removed += 1;
      } catch {
        // One refusal (an active team) must not abort the rest of the prune.
        failed.push(project.id);
      }
    }
    ctx.stopSpinner();
    console.log(
      `\n${FG_GREEN}✓ Pruned ${removed} of ${dead.length} unopenable project(s)${RESET}`,
    );
    if (failed.length > 0) {
      console.log(
        `${FG_RED}  Kept ${failed.length}: ${failed.join(", ")}${RESET}`,
      );
    }
    console.log(
      `${DIM}  Registry entries only — no directory was touched.${RESET}\n`,
    );
  } catch (err) {
    ctx.stopSpinner();
    console.error(`${FG_RED}Failed to prune projects: ${err}${RESET}`);
  }
  ctx.rl.prompt();
  return;
}
