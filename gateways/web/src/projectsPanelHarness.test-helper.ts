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
  textContent: string;
  title: string;
  onclick: ((event?: unknown) => void) | null;
  onkeydown: ((event: Record<string, unknown>) => void) | null;
  dataset: Record<string, string>;
  attrs: Record<string, string>;
  children: Child[];
  appendChild(el: Child): Child;
  setAttribute(k: string, v: string): void;
}

export type Project = {
  id: string;
  cwd: string;
  description?: string;
  exists?: boolean;
  trust_scope?: "full" | "read-only" | "none" | "off";
  active_teams?: Array<{ id: string; task?: string; mode?: string }>;
};

export type Child = {
  className: string;
  value: string;
  type: string;
  disabled: boolean;
  textContent: string;
  title: string;
  onclick: ((event?: unknown) => void) | null;
  attrs: Record<string, string>;
  setAttribute(k: string, v: string): void;
};

export function loadPanel(
  opts: {
    activeTab?: string;
    homeTab?: boolean;
    confirm?: boolean;
    withNewWorkspace?: boolean;
  } = {},
) {
  const rows: Row[] = [];
  const submitted: string[] = [];
  const newWorkspaceEl = opts.withNewWorkspace
    ? {
        children: [] as Child[],
        appendChild(el: Child) {
          this.children.push(el);
          return el;
        },
      }
    : undefined;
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
      textContent: "",
      title: "",
      onclick: null,
      onkeydown: null,
      dataset: {},
      attrs,
      children: [],
      appendChild(el: Child) {
        this.children.push(el);
        return el;
      },
      setAttribute(k: string, v: string) {
        attrs[k] = v;
      },
    };
  };

  const sandbox: Record<string, unknown> = {
    document: { createElement: () => makeEl() },
  };
  sandbox.window = sandbox;
  const trustSrc = fs.readFileSync(
    path.join(publicDir, "projectsTrust.js"),
    "utf-8",
  );
  vm.runInNewContext(trustSrc, sandbox, { filename: "projectsTrust.js" });
  const src = fs.readFileSync(
    path.join(publicDir, "projectsPanel.js"),
    "utf-8",
  );
  vm.runInNewContext(src, sandbox, { filename: "projectsPanel.js" });

  // Same shape moduleGuard serves the real page: the trust module is created
  // first and handed to the panel as a dependency (#891 review).
  const trust = (
    sandbox.KervanProjectsTrust as {
      create: () => {
        badge: (p: Project, esc: (s: unknown) => string) => string;
        gateOffLine: (projects: Project[]) => string | null;
      };
    }
  ).create();
  const panel = (
    sandbox.KervanProjectsPanel as {
      create: (deps: Record<string, unknown>) => {
        render: (p: Project[]) => void;
      };
    }
  ).create({
    listEl,
    newWorkspaceEl,
    submitPrompt: (command: string) => {
      submitted.push(command);
      return true;
    },
    confirmAction: () => opts.confirm ?? true,
    esc: (s: unknown) =>
      String(s ?? "")
        .replace(/&/g, "&amp;")
        .replace(/</g, "&lt;"),
    trust,
    getActiveTab: () => opts.activeTab ?? "__none__",
    getTab: () => ({ state: { sessionId: opts.homeTab ? "home" : "abc" } }),
    openHome: () => {
      homes += 1;
    },
    openProject: (p: Project) => {
      opened.push(p);
    },
  });

  return {
    panel,
    rows,
    opened,
    submitted,
    newWorkspaceEl,
    homesLeft: () => homes,
  };
}

export const rowFor = (rows: Row[], cwd: string) =>
  rows.find((r) => r.dataset.cwd === cwd);
