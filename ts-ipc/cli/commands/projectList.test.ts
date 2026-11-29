/**
 * `/project list` rendering (#788).
 *
 * The row text is the only thing that tells an operator a registered workspace is
 * unopenable, so it is asserted as words with the colour codes stripped: a badge
 * that renders the wrong fact is indistinguishable from no badge at all once the
 * ANSI escapes are in the way.
 */
import assert from "node:assert/strict";
import { describe, it } from "node:test";

import { printMissingWorkspaces, printProjectRow } from "./projectList.js";
import type { ProjectListItem } from "./project.js";

const ANSI = /\u001b\[[0-9;]*m/g;

/** Run `fn` with `console.log` captured, and hand back what it printed. */
function captured(fn: () => void): string[] {
  const lines: string[] = [];
  const original = console.log;
  console.log = (...args: unknown[]) => lines.push(args.join(" "));
  try {
    fn();
  } finally {
    console.log = original;
  }
  return lines.map((l) => l.replace(ANSI, ""));
}

const project = (over: Partial<ProjectListItem> = {}): ProjectListItem => ({
  id: "abc12345",
  name: "kervan",
  cwd: "/home/op/Projects/kervan",
  description: "the monorepo",
  ...over,
});

describe("printProjectRow", () => {
  it("says Idle for a live project and never says missing", () => {
    const [first] = captured(() => printProjectRow(project(), 0));
    assert.match(first, /1\.\s+kervan/);
    assert.match(first, /🟢 Idle/);
    assert.doesNotMatch(first, /missing/);
  });

  it("treats an absent exists as openable, because 'not told' is not 'gone'", () => {
    const [first] = captured(() => printProjectRow(project(), 0));
    assert.doesNotMatch(first, /missing/);
  });

  it("badges a project whose directory is gone", () => {
    const [first] = captured(() =>
      printProjectRow(project({ exists: false }), 0),
    );
    assert.match(first, /⚠ missing/);
  });

  it("keeps both facts when a dead workspace also runs a team", () => {
    const [first] = captured(() =>
      printProjectRow(
        project({
          exists: false,
          active_teams: [
            { id: "team-1", task: "audit", mode: "dag", agent_count: 3 },
          ],
        }),
        0,
      ),
    );
    assert.match(first, /⏳ Active Team \(team-1\)/);
    assert.match(first, /⚠ missing/);
  });

  it("falls back to the id when the registry carries no description", () => {
    const [first] = captured(() =>
      printProjectRow(project({ name: undefined, description: undefined }), 2),
    );
    assert.match(first, /3\.\s+abc12345/);
  });
});

describe("printMissingWorkspaces", () => {
  const live = project({ id: "live" });
  const dead = project({ id: "dead", exists: false });

  it("prints nothing when every entry resolves", () => {
    assert.deepEqual(
      captured(() => printMissingWorkspaces([live])),
      [],
    );
  });

  it("counts once, and pluralises the verb for a single dead entry", () => {
    const lines = captured(() =>
      printMissingWorkspaces([dead, live, live, live]),
    );
    assert.equal(lines.length, 1);
    // "1 of 4 registered workspaces no longer exists" — the same sentence the chat
    // surfaces print for the same data.
    assert.match(
      lines[0],
      /⚠ 1 of 4 registered workspaces no longer exists on this host and cannot be opened\./,
    );
  });

  it("pluralises both the noun and the verb when everything is gone", () => {
    const lines = captured(() => printMissingWorkspaces([dead, dead]));
    assert.match(
      lines[0],
      /2 of 2 registered workspaces no longer exist on this host/,
    );
  });
});
