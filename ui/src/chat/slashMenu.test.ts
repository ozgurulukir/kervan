import { describe, expect, it } from "vitest";
import { CANONICAL_COMMAND_REGISTRY } from "../../../ts-ipc/gateway/commands/registry";
import { COMMANDS } from "./slashCommands";
import {
  acceptedSlashValue,
  createSlashMenuModel,
  filterSlashCommands,
  slashOptionId,
} from "./slashMenu";

describe("slash commands", () => {
  it("projects the canonical registry in order", () => {
    const expected = Object.entries(CANONICAL_COMMAND_REGISTRY).map(
      ([name, def]) => ({
        name,
        description: def.description,
        ...(def.usage ? { usage: def.usage } : {}),
        privileged: def.privileged === true,
      }),
    );
    expect(COMMANDS).toEqual(expected);
    expect(COMMANDS.length).toBeGreaterThanOrEqual(40);
    expect(COMMANDS.some((command) => command.privileged)).toBe(true);
  });

  it("filters only while the whole value is a slash token", () => {
    expect(filterSlashCommands(COMMANDS, "").length).toBe(0);
    expect(filterSlashCommands(COMMANDS, "/hel").map((c) => c.name)).toEqual([
      "/help",
    ]);
    expect(filterSlashCommands(COMMANDS, "/help me").length).toBe(0);
    expect(filterSlashCommands(COMMANDS, "/help", "/help").length).toBe(0);
  });

  it("handles navigation, acceptance, IME and Escape dismissal", () => {
    const model = createSlashMenuModel(COMMANDS);
    model.onInput("/h");
    expect(model.isOpen).toBe(true);
    const first = model.items()[0];
    expect(first).toBeDefined();
    expect(model.activeIndex).toBe(0);
    expect(model.keydown({ key: "ArrowDown" }).type).toBe("move");
    expect(model.keydown({ key: "Enter", isComposing: true }).type).toBe(
      "none",
    );
    const accepted = model.keydown({ key: "Tab" });
    expect(accepted.type).toBe("accept");
    if (accepted.type === "accept") {
      expect(accepted.value).toBe(acceptedSlashValue(accepted.command));
      expect(accepted.value.startsWith("/")).toBe(true);
    }
    expect(model.isOpen).toBe(false);
    expect(slashOptionId(first!)).toBe("slash-opt-" + first!.name.slice(1));

    model.onInput("/help");
    const dismissed = model.keydown({ key: "Escape" });
    expect(dismissed.type).toBe("dismiss");
    expect(model.isOpen).toBe(false);
    expect(model.items()).toEqual([]);
    expect(model.acceptByName("/help")).toBe("/help ");
    expect(model.pointerSelect("/clear")).toBe("/clear ");
    model.onInput("/help");
    model.dismissedForValue("/help");
    expect(model.items()).toEqual([]);
  });
});
