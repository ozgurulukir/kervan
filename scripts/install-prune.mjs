#!/usr/bin/env node
// Prune work install.sh cannot express inline: retired gateway directories
// (#778) and the final prune-totals banner. Both use the same machine-readable
// side channel, KERVAN_PRUNE_COUNTS_FILE, instead of parsing the human-facing
// summary lines the operator reads.
//
//   install-prune.mjs retired <install-dir>
//   install-prune.mjs banner

import fs from "node:fs";
import path from "node:path";

const KNOWN_GATEWAYS = new Set(["telegram", "web", "feishu", "whatsapp"]);
const COUNTS_FILE = process.env.KERVAN_PRUNE_COUNTS_FILE;
const DRY_RUN = process.env.KERVAN_INSTALL_DRY_RUN === "1";
const NO_PRUNE = process.env.KERVAN_INSTALL_NO_PRUNE === "1";

function appendCounts({ files = 0, gateways = 0, stuck = 0, unreadable = 0 }) {
  if (!COUNTS_FILE) return;
  try {
    fs.appendFileSync(
      COUNTS_FILE,
      `files=${files} gateways=${gateways} stuck=${stuck} unreadable=${unreadable}\n`,
    );
  } catch {
    // Totals are informational; never fail an install over the side channel.
  }
}

function readCounts() {
  const totals = { files: 0, gateways: 0, stuck: 0, unreadable: 0 };
  if (!COUNTS_FILE) return totals;
  let text;
  try {
    text = fs.readFileSync(COUNTS_FILE, "utf8");
  } catch {
    return totals;
  }
  for (const line of text.split(/\r?\n/)) {
    for (const key of Object.keys(totals)) {
      const match = line.match(new RegExp(`\\b${key}=(\\d+)\\b`));
      if (match) totals[key] += Number(match[1]);
    }
  }
  return totals;
}

function pruneRetired(installDir) {
  const gatewaysDir = path.join(installDir, "gateways");
  let removed = 0;
  let stuck = 0;
  if (!fs.existsSync(gatewaysDir)) {
    appendCounts();
    return;
  }
  let entries;
  try {
    entries = fs.readdirSync(gatewaysDir, { withFileTypes: true });
  } catch {
    console.error(
      `⚠️  could not enumerate ${gatewaysDir} — retired gateways may remain`,
    );
    appendCounts({ unreadable: 1 });
    return;
  }
  for (const entry of entries) {
    // Real directories only: a symlink is an operator's pointer, not an
    // installer-created package, and following it could delete outside the
    // install root.
    if (!entry.isDirectory() || KNOWN_GATEWAYS.has(entry.name)) continue;
    const dir = path.join(gatewaysDir, entry.name);
    const manifest = path.join(dir, "package.json");
    let name;
    try {
      if (!fs.lstatSync(manifest).isFile()) continue;
      const pkg = JSON.parse(fs.readFileSync(manifest, "utf8"));
      name = typeof pkg.name === "string" ? pkg.name : "";
    } catch {
      // No manifest, or unreadable: not proven installer-created. Fail closed.
      continue;
    }
    if (!name.startsWith("kervan-")) continue;

    // Reported exactly like a stale file inside a package (#773): the dir is
    // the unit here, so the line ends at the directory name.
    if (NO_PRUNE) {
      removed += 1;
      continue;
    }
    if (DRY_RUN) {
      console.log(`  pruned stale gateways/${entry.name} (dry run)`);
      removed += 1;
      continue;
    }
    try {
      fs.rmSync(dir, { recursive: true, force: true });
      console.log(`  pruned stale gateways/${entry.name}`);
      removed += 1;
    } catch {
      console.error(
        `⚠️  could not remove gateways/${entry.name} — fix its ownership/mode and re-run`,
      );
      stuck += 1;
    }
  }
  appendCounts({ gateways: removed, stuck });
}

function banner() {
  const totals = readCounts();
  let mode = "";
  let verb = "removed";
  if (DRY_RUN) {
    mode = " (dry run)";
    verb = "would be removed";
  } else if (NO_PRUNE) {
    mode = " (no prune)";
    verb = "skipped";
  }
  console.log(
    `  Prune totals${mode}: ${totals.files} stale file(s) ${verb}, ` +
      `${totals.gateways} retired gateway(s) ${verb}, ` +
      `${totals.stuck} could not be removed, ${totals.unreadable} unreadable`,
  );
}

const [subcommand, installDir] = process.argv.slice(2);
if (subcommand === "retired" && installDir) pruneRetired(installDir);
else if (subcommand === "banner") banner();
else {
  console.error("usage: install-prune.mjs retired <install-dir> | banner");
  process.exit(1);
}
