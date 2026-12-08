import { test } from "node:test";
import assert from "node:assert/strict";
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";
import {
  findMeshCommand,
  MESH_COMMANDS,
  meshPositionals,
  parseMeshProjectsFlag,
  parseMeshTier,
  parseProjectsList,
} from "./commandSpec.js";

test("every daemon mesh RPC has a TS subcommand (#865)", () => {
  const here = path.dirname(fileURLToPath(import.meta.url));
  const router = fs.readFileSync(
    path.resolve(here, "../../kervan-core/src/ipc/router.rs"),
    "utf8",
  );
  const rpcNames = [
    ...router.matchAll(/#\[serde\(rename = "(mesh[A-Za-z]+)"[^\]]*\)\]/g),
  ].map((match) => match[1]);

  // Parser sanity: a rename-format change must fail loudly, not silently
  // compare two empty sets.
  assert.ok(
    rpcNames.length >= 10,
    `expected the mesh RPC block in router.rs, got ${rpcNames.join(", ")}`,
  );

  const surfaced = new Set(MESH_COMMANDS.map((command) => command.rpc));
  for (const rpc of rpcNames) {
    assert.ok(
      surfaced.has(rpc),
      `${rpc} has no /mesh subcommand; add it to MESH_COMMANDS`,
    );
  }
  for (const command of MESH_COMMANDS) {
    assert.ok(
      rpcNames.includes(command.rpc),
      `${command.name} claims ${command.rpc}, which router.rs does not define`,
    );
  }
});

test("aliases resolve through the same spec the dispatchers use", () => {
  assert.equal(findMeshCommand("unpair")?.name, "remove");
  assert.equal(findMeshCommand("STATUS")?.name, "status");
  assert.equal(findMeshCommand("not-a-command"), undefined);
});

test("positionals skip value flags instead of treating the flag as the id", () => {
  assert.deepEqual(meshPositionals(["--tier", "admin", "laptop"]), ["laptop"]);
  assert.deepEqual(meshPositionals(["laptop", "--tier", "admin"]), ["laptop"]);
  assert.deepEqual(meshPositionals(["--approved", "--tier", "worker"]), []);
  assert.equal(
    parseMeshTier(["--tier", "admin", "laptop"], "worker", 1),
    "admin",
  );
  assert.deepEqual(meshPositionals(["--projects", "repo-a,repo-b", "laptop"]), [
    "laptop",
  ]);
  assert.deepEqual(
    parseMeshProjectsFlag(["approve", "laptop", "--projects", "a, b,a"]),
    ["a", "b"],
  );
  assert.deepEqual(parseProjectsList("none"), []);
  assert.equal(
    parseMeshTier(["--projects", "admin", "laptop"], "worker", 1),
    "worker",
  );
  assert.equal(
    parseMeshTier(["--tier=director", "laptop"], "worker", 1),
    "director",
  );
  assert.equal(parseMeshProjectsFlag(["laptop", "--projects"]), undefined);
});
