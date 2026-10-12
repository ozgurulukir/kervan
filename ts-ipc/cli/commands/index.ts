import type { CliCommand } from "../types.js";
import { findCommands } from "./find.js";
import { gitCommands } from "./git.js";
import { modelCommands } from "./model.js";
import { projectCommands } from "./project.js";
import { sessionCommands } from "./session.js";
import { systemCommands } from "./system.js";
import { teamCommands } from "./team.js";
import { toolsCommands } from "./tools.js";

export * from "./system.js";
export * from "./tools.js";
export * from "./find.js";
export * from "./model.js";
export * from "./session.js";
export * from "./git.js";
export * from "./team.js";
export * from "./project.js";

export const allModularCommands: CliCommand[] = [
  ...systemCommands,
  ...toolsCommands,
  ...findCommands,
  ...modelCommands,
  ...sessionCommands,
  ...gitCommands,
  ...teamCommands,
  ...projectCommands,
];
