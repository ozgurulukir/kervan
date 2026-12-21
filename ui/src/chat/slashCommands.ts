/**
 * Slash-command projection for the composer (#1083).
 *
 * The retired vanilla page copied `CANONICAL_COMMAND_REGISTRY` by hand and
 * pinned the copy with a test; the SolidJS bundle imports the registry itself,
 * so the menu cannot drift from the commands the daemon accepts.
 */
import { CANONICAL_COMMAND_REGISTRY } from "../../../ts-ipc/gateway/commands/registry";

export interface SlashCommand {
  name: string;
  description: string;
  usage?: string;
  privileged: boolean;
}

export const COMMANDS: readonly SlashCommand[] = Object.entries(
  CANONICAL_COMMAND_REGISTRY,
).map(([name, definition]) => ({
  name,
  description: definition.description,
  ...(definition.usage ? { usage: definition.usage } : {}),
  privileged: definition.privileged === true,
}));
