/** Slash-autocomplete model migrated from `slashMenu.js` (#1083). */
import { COMMANDS, type SlashCommand } from "./slashCommands";

export interface SlashMenuKeyInput {
  key: string;
  isComposing?: boolean;
  keyCode?: number;
}

export type SlashMenuKeyResult =
  | { type: "none" }
  | { type: "move"; activeIndex: number }
  | { type: "accept"; command: SlashCommand; value: string }
  | { type: "close" }
  | { type: "dismiss" };

export function filterSlashCommands(
  commands: readonly SlashCommand[],
  value: string,
  dismissedFor: string | null = null,
): SlashCommand[] {
  if (!value.startsWith("/") || /\s/.test(value)) return [];
  if (dismissedFor === value) return [];
  const query = value.toLowerCase();
  return commands.filter((command) =>
    command.name.toLowerCase().startsWith(query),
  );
}

export function slashOptionId(command: SlashCommand): string {
  return "slash-opt-" + command.name.slice(1);
}

export function acceptedSlashValue(command: SlashCommand): string {
  return command.name + " ";
}

export interface SlashMenuModel {
  readonly value: string;
  readonly activeIndex: number;
  readonly isOpen: boolean;
  readonly dismissedFor: string | null;
  items(): SlashCommand[];
  onInput(value: string): void;
  keydown(event: SlashMenuKeyInput): SlashMenuKeyResult;
  accept(command: SlashCommand | undefined): string | null;
  acceptByName(name: string): string | null;
  pointerSelect(name: string): string | null;
  close(): void;
  dismissedForValue(value: string): void;
}

export function createSlashMenuModel(
  commands: readonly SlashCommand[] = COMMANDS,
): SlashMenuModel {
  let value = "";
  let activeIndex = -1;
  let dismissedFor: string | null = null;

  const items = (query = value) =>
    filterSlashCommands(commands, query, dismissedFor);

  const accept = (command: SlashCommand | undefined): string | null => {
    if (!command) return null;
    const next = acceptedSlashValue(command);
    value = next;
    dismissedFor = null;
    close();
    return next;
  };

  const close = () => {
    activeIndex = -1;
  };

  const model: SlashMenuModel = {
    get value() {
      return value;
    },
    get activeIndex() {
      return activeIndex;
    },
    get isOpen() {
      return items().length > 0 && activeIndex >= 0;
    },
    get dismissedFor() {
      return dismissedFor;
    },
    items,
    onInput(next: string) {
      value = next;
      dismissedFor = null;
      activeIndex = items().length ? 0 : -1;
    },
    keydown(event: SlashMenuKeyInput): SlashMenuKeyResult {
      if (event.isComposing || event.keyCode === 229) return { type: "none" };
      if (!model.isOpen) return { type: "none" };
      const list = items();
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        const direction = event.key === "ArrowDown" ? 1 : -1;
        activeIndex = list.length
          ? (activeIndex + direction + list.length) % list.length
          : -1;
        return { type: "move", activeIndex };
      }
      if (event.key === "Enter" || event.key === "Tab") {
        const command = list[activeIndex >= 0 ? activeIndex : 0];
        const next = accept(command);
        return command && next !== null
          ? { type: "accept", command, value: next }
          : { type: "none" };
      }
      if (event.key === "Escape") {
        dismissedFor = value;
        close();
        return { type: "dismiss" };
      }
      return { type: "none" };
    },
    accept,
    acceptByName(name: string) {
      return accept(commands.find((command) => command.name === name));
    },
    pointerSelect(name: string) {
      return accept(commands.find((command) => command.name === name));
    },
    close,
    dismissedForValue(next: string) {
      dismissedFor = next;
      close();
    },
  };
  return model;
}
