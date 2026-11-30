/**
 * `projectsPanel.js` loaded against a stand-in DOM (#788).
 *
 * The module is a browser script that takes its dependencies as arguments, so it can
 * be run in a `vm` context with a row factory that records what it was given — which
 * is how the "is this row a control?" questions are asked. `projectsPanel.test.ts`
 * and `rowPaint.test.ts` both need it: one for behaviour, one to get the markup the
 * stylesheet audit renders.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import * as vm from "node:vm";
import { fileURLToPath } from "node:url";

export const publicDir = path.resolve(
  path.dirname(fileURLToPath(import.meta.url)),
  "../public",
);

export interface Row {
  className: string;
  innerHTML: string;
  title: string;
  onclick: (() => void) | null;
  dataset: Record<string, string>;
  attrs: Record<string, string>;
  setAttribute(k: string, v: string): void;
}

export type Project = {
  id: string;
  cwd: string;
  description?: string;
  exists?: boolean;
};

export function loadPanel(
  opts: { activeTab?: string; homeTab?: boolean } = {},
) {
  const rows: Row[] = [];
  const listEl = {
    children: rows,
    set innerHTML(_v: string) {
      rows.length = 0;
    },
    get innerHTML() {
      return "";
    },
    appendChild(el: Row) {
      rows.push(el);
      return el;
    },
  };
  const opened: Project[] = [];
  let homes = 0;

  const makeEl = (): Row => {
    const attrs: Record<string, string> = {};
    return {
      className: "",
      innerHTML: "",
      title: "",
      onclick: null,
      dataset: {},
      attrs,
      setAttribute(k: string, v: string) {
        attrs[k] = v;
      },
    };
  };

  const sandbox: Record<string, unknown> = {
    document: { createElement: () => makeEl() },
  };
  sandbox.window = sandbox;
  const src = fs.readFileSync(
    path.join(publicDir, "projectsPanel.js"),
    "utf-8",
  );
  vm.runInNewContext(src, sandbox, { filename: "projectsPanel.js" });

  const panel = (
    sandbox.KervanProjectsPanel as {
      create: (deps: Record<string, unknown>) => {
        render: (p: Project[]) => void;
      };
    }
  ).create({
    listEl,
    esc: (s: unknown) =>
      String(s ?? "")
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;"),
    getActiveTab: () => opts.activeTab ?? "__none__",
    getTab: () => ({ state: { sessionId: opts.homeTab ? "home" : "abc" } }),
    openHome: () => {
      homes += 1;
    },
    openProject: (p: Project) => {
      opened.push(p);
    },
  });

  return { panel, rows, opened, homesLeft: () => homes };
}

export const rowFor = (rows: Row[], cwd: string) =>
  rows.find((r) => r.dataset.cwd === cwd);
