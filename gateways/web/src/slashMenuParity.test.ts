/**
 * The slash-menu command list is a static client-side projection of the
 * canonical registry (#1083). Nothing at runtime fetches it — the page has
 * no new RPC — so the ONLY thing keeping the projection honest is this pin:
 * names, descriptions, usage strings and the privileged flag must match
 * `CANONICAL_COMMAND_REGISTRY` exactly, in order, or the menu lies about
 * what the server will accept.
 */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import { CANONICAL_COMMAND_REGISTRY } from "../../../ts-ipc/gateway/commands/registry.js";

const PUBLIC = new URL("../public/", import.meta.url);

interface SlashCommand {
  name: string;
  description: string;
  usage?: string;
  privileged: boolean;
}

/** Load slashCommands.js the way the browser does and read its static list. */
function clientCommands(): SlashCommand[] {
  const window: { KervanSlashCommands?: { COMMANDS: SlashCommand[] } } = {};
  const source = fs.readFileSync(new URL("slashCommands.js", PUBLIC), "utf8");
  new Function("window", source)(window);
  assert.ok(
    window.KervanSlashCommands,
    "slashCommands.js must register itself",
  );
  return window.KervanSlashCommands.COMMANDS;
}

describe("slash menu projection parity (#1083)", () => {
  test("the client list matches the canonical registry exactly", () => {
    const expected: SlashCommand[] = Object.entries(
      CANONICAL_COMMAND_REGISTRY,
    ).map(([name, def]) => ({
      name,
      description: def.description,
      ...(def.usage ? { usage: def.usage } : {}),
      privileged: def.privileged === true,
    }));
    assert.ok(
      expected.length >= 40,
      `the registry is not empty (${expected.length})`,
    );
    assert.deepEqual(clientCommands(), expected);
  });

  test("privileged entries are flagged, not hidden", () => {
    const privileged = clientCommands().filter((c) => c.privileged);
    assert.ok(privileged.length > 0, "some commands are privileged");
    for (const c of privileged) {
      const def = CANONICAL_COMMAND_REGISTRY[c.name];
      assert.equal(
        def?.privileged,
        true,
        `${c.name} must be privileged upstream`,
      );
    }
  });

  // Half-deploy (#1083, the split): slashMenu.js without slashCommands.js
  // must degrade to an inert menu, not a dead composer — moduleGuard cannot
  // cover a sibling data file, so the tolerance lives in create() itself.
  test("a missing command list leaves an inert menu, not a thrown page", () => {
    const window: Record<string, unknown> = { addEventListener: () => {} };
    const source = fs.readFileSync(new URL("slashMenu.js", PUBLIC), "utf8");
    new Function("window", "document", source)(window, {});
    const menu = window.KervanSlashMenu as {
      create: (deps: object) => {
        onInput: () => void;
        acceptByName: (name: string) => boolean;
        isOpen: () => boolean;
      };
    };
    const api = menu.create({ inputEl: undefined, menuEl: undefined });
    assert.equal(typeof api.onInput, "function");
    assert.equal(typeof api.acceptByName, "function");
    assert.equal(api.isOpen(), false);
  });
});
