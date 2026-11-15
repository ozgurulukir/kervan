import type { CliCommand } from "../types.js";
import { cronCommands } from "./cron.js";
import { docCommands } from "./doc.js";
import { evolutionCommands } from "./evolution.js";
import { historyCommands } from "./history.js";
import { findCommands } from "./find.js";
import { gitCommands } from "./git.js";
import { memoryCommands } from "./memory.js";
import { meshCommands } from "./mesh.js";
import { modelCommands } from "./model.js";
import { projectCommands } from "./project.js";
import { permissionCommands } from "./permissions.js";
import { sessionCommands } from "./session.js";
import { specCommands } from "./spec.js";
import { systemCommands } from "./system.js";
import { taskCommands } from "./task.js";
import { telemetryCommands } from "./telemetry.js";
import { teamCommands } from "./team.js";
import { telegramCommands } from "./telegram.js";
import { templateCommands } from "./template.js";
import { toolsCommands } from "./tools.js";
import { wakeCommands } from "./wake.js";

export * from "./system.js";
export * from "./tools.js";
export * from "./find.js";
export * from "./mesh.js";
export * from "./model.js";
export * from "./session.js";
export * from "./git.js";
export * from "./team.js";
export * from "./project.js";
export * from "./permissions.js";
export * from "./cron.js";
export * from "./doc.js";
export * from "./evolution.js";
export * from "./history.js";
export * from "./telegram.js";
export * from "./wake.js";
export * from "./memory.js";
export * from "./task.js";
export * from "./telemetry.js";
export * from "./template.js";
export * from "./spec.js";

export const allModularCommands: CliCommand[] = [
  ...systemCommands,
  ...toolsCommands,
  ...findCommands,
  ...meshCommands,
  ...modelCommands,
  ...sessionCommands,
  ...historyCommands,
  ...gitCommands,
  ...teamCommands,
  ...projectCommands,
  ...permissionCommands,
  ...cronCommands,
  ...wakeCommands,
  ...memoryCommands,
  ...taskCommands,
  ...telemetryCommands,
  ...templateCommands,
  ...specCommands,
  ...docCommands,
  ...telegramCommands,
  ...evolutionCommands,
];
