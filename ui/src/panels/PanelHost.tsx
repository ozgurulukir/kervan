/**
 * Icon rail + panel overlay host (#1239 cutover). Rail/overlay ids
 * match the legacy shell so `chat/a11y.ts` Escape/focus-trap keeps
 * working; this host owns list-panel `rpcResult` routing and sends
 * the matching list RPC on open. Panels mount only while open.
 */
import {
  For,
  Show,
  createEffect,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import "./panels.css";
import type { Transport } from "../transport/types";
import { PanelBody, type PanelDiff, type PanelId } from "./PanelBody";
import { asRecord, displayOf, textOf } from "./model";
import { onRpcResult, sendRpc, type PanelRpc } from "./panelTransport";
import {
  cronJobsOf,
  memoriesOf,
  tasksOf,
  type BackgroundTask,
  type CronJob,
  type MemoryEntry,
} from "./panels";
import { projectsOf, type ProjectEntry } from "./projects";

export type { PanelDiff, PanelId } from "./PanelBody";

export type SplitPanelId = "graph" | "mailbox" | "diff";

export function isSplitPanel(id: PanelId): id is SplitPanelId {
  return id === "graph" || id === "mailbox" || id === "diff";
}

export interface PanelHostProps {
  transport: Transport;
  activeCwd?: string | null;
  activeSessionId?: string | null;
  currentModel?: string;
  themeKey?: string;
  diff?: PanelDiff | null;
  activeSplit?: SplitPanelId | null;
  onToggleSplit?: (id: SplitPanelId) => void;
  onProjectsChange?: (projects: readonly ProjectEntry[]) => void;
  onOpenProject?: (cwd: string) => void;
  onSubmitPrompt?: (command: string) => boolean | void;
}

const RAIL: readonly RailEntry[] = (
  [
    ["model", "\u{1F916}", "Model", "Model Management"],
    ["memory", "\u{1F9E0}", "Memory", "Memory Management"],
    ["cron", "\u23F0", "Cron", "Cron Jobs"],
    ["tasks", "\u{1F4CB}", "Tasks", "Background Tasks"],
    ["live", "\u{1F7E2}", "Live", "Live Sessions"],
    ["graph", "\u{1F4CA}", "Graph", "Graph & DAG"],
    ["mailbox", "\u{1F4EC}", "Mailbox", "Mailbox"],
    ["mcp", "\u{1F50C}", "MCP", "MCP Servers"],
    ["projects", "\u{1F4C1}", "Projects", "Projects"],
    ["diff", "\u{1F4C4}", "Diff", "Diff Preview"],
  ] as const
).map(([id, glyph, label, title]) => ({
  id,
  glyph,
  label,
  title: glyph + " " + title,
}));

interface RailEntry {
  id: PanelId;
  glyph: string;
  label: string;
  title: string;
}

const OPEN_RPC: Partial<Record<PanelId, string>> = {
  model: "config.model",
  memory: "memoryList",
  cron: "cronList",
  tasks: "taskList",
  projects: "projectsList",
};

export function PanelHost(props: PanelHostProps) {
  const [open, setOpen] = createSignal<PanelId | null>(null);
  const [memories, setMemories] = createSignal<MemoryEntry[]>([]);
  const [jobs, setJobs] = createSignal<CronJob[]>([]);
  const [tasks, setTasks] = createSignal<BackgroundTask[]>([]);
  const [projects, setProjects] = createSignal<ProjectEntry[]>([]);
  const [modelConfig, setModelConfig] = createSignal<unknown>(null);
  const [modelResult, setModelResult] = createSignal("");

  onMount(() => {
    const offs = [
      onRpcResult(props.transport, "memoryList", (d) =>
        setMemories(memoriesOf(d)),
      ),
      onRpcResult(props.transport, "cronList", (d) => setJobs(cronJobsOf(d))),
      onRpcResult(props.transport, "taskList", (d) => setTasks(tasksOf(d))),
      onRpcResult(props.transport, "config.model", (d) => setModelConfig(d)),
      onRpcResult(props.transport, "switchModel", (d) => {
        const record = asRecord(d);
        setModelResult(
          displayOf(record?.message) ||
            (record?.ok === false ? "Switch failed." : "Switch sent."),
        );
      }),
      onRpcResult(props.transport, "projectsList", (d) => {
        const list = projectsOf(d);
        setProjects(list);
        props.onProjectsChange?.(list);
      }),
    ];
    sendRpc(props.transport, "projectsList");
    onCleanup(() => offs.forEach((off) => off()));
  });

  createEffect(() => {
    const id = open();
    const method = id ? OPEN_RPC[id] : undefined;
    if (method) sendRpc(props.transport, method);
  });

  const close = (): void => {
    setOpen(null);
  };
  const title = (): string => RAIL.find((e) => e.id === open())?.title ?? "";
  const panelRpc: PanelRpc = (method, params) =>
    sendRpc(props.transport, method, params);
  const stopTask = (taskId: string): void => {
    panelRpc("taskStop", { task_id: taskId });
  };
  const openProject = (project: ProjectEntry): void => {
    const cwd = textOf(project.cwd);
    if (cwd) props.onOpenProject?.(cwd);
  };

  const isActive = (id: PanelId): boolean =>
    isSplitPanel(id) && props.onToggleSplit
      ? props.activeSplit === id
      : open() === id;

  const onRailClick = (id: PanelId): void => {
    if (isSplitPanel(id) && props.onToggleSplit) {
      setOpen(null);
      props.onToggleSplit(id);
      return;
    }
    setOpen(open() === id ? null : id);
  };

  return (
    <>
      <nav id="icon-rail" aria-label="Panels and tools">
        <div class="rail-logo" aria-hidden="true">
          {"\u26F5"}
        </div>
        <For each={RAIL}>
          {(entry) => (
            <button
              type="button"
              class={"rail-btn" + (isActive(entry.id) ? " active" : "")}
              title={entry.title}
              aria-label={entry.label}
              aria-current={isActive(entry.id) ? "true" : undefined}
              onClick={() => onRailClick(entry.id)}
            >
              <span class="rail-glyph" aria-hidden="true">
                {entry.glyph}
              </span>
              <span class="rail-label">{entry.label}</span>
            </button>
          )}
        </For>
      </nav>
      <Show when={open()}>
        {(id) => (
          <div
            id="panel-overlay"
            role="dialog"
            aria-modal="true"
            aria-labelledby="panel-title"
          >
            <div id="panel-modal">
              <div id="panel-header">
                <span id="panel-title">{title()}</span>
                <button
                  type="button"
                  id="panel-close"
                  aria-label="Close panel"
                  onClick={close}
                >
                  {"\u2715"}
                </button>
              </div>
              <div id="panel-body">
                <PanelBody
                  open={id()}
                  transport={props.transport}
                  memories={memories()}
                  jobs={jobs()}
                  tasks={tasks()}
                  projects={projects()}
                  modelConfig={modelConfig()}
                  modelResult={modelResult()}
                  currentModel={props.currentModel}
                  activeCwd={props.activeCwd}
                  activeSessionId={props.activeSessionId}
                  themeKey={props.themeKey}
                  diff={props.diff}
                  onClose={close}
                  onOpenProject={openProject}
                  onOpenHome={() => props.onOpenProject?.("__home__")}
                  onSubmitPrompt={props.onSubmitPrompt}
                  onSwitchModel={(m) => panelRpc("switchModel", { model: m })}
                  onStopTask={stopTask}
                />
              </div>
            </div>
          </div>
        )}
      </Show>
    </>
  );
}
