/**
 * Overlay body switch for the panel host (#1239 cutover): renders
 * exactly the open panel, so transport panels mount (subscribe,
 * fetch, poll) only while visible and unmount on close. Data for
 * the presentational list panels arrives as host-routed props.
 */
import { Show } from "solid-js";
import type { Transport } from "../transport/types";
import { DiffPanel } from "./DiffPanel";
import { GraphPanel } from "./GraphPanel";
import { LivePanel } from "./LivePanel";
import { CronPanel, MemoryPanel, TasksPanel } from "./ListPanels";
import { MailboxPanel } from "./MailboxPanel";
import { McpPanel } from "./McpPanel";
import { ModelPanel } from "./ModelPanel";
import { ProjectsPanel } from "./ProjectsPanel";
import type { BackgroundTask, CronJob, MemoryEntry } from "./panels";
import type { ProjectEntry } from "./projects";

export type PanelId =
  | "model"
  | "memory"
  | "cron"
  | "tasks"
  | "live"
  | "graph"
  | "mailbox"
  | "mcp"
  | "projects"
  | "diff";

export interface PanelDiff {
  title: string;
  diff: string;
}

export interface PanelBodyProps {
  open: PanelId;
  transport: Transport;
  memories: readonly MemoryEntry[];
  jobs: readonly CronJob[];
  tasks: readonly BackgroundTask[];
  projects: readonly ProjectEntry[];
  modelConfig: unknown;
  modelResult: string;
  currentModel?: string;
  activeCwd?: string | null;
  activeSessionId?: string | null;
  themeKey?: string;
  diff?: PanelDiff | null;
  onClose: () => void;
  onOpenProject: (project: ProjectEntry) => void;
  onOpenHome: () => void;
  onSubmitPrompt?: (command: string) => boolean | void;
  onSwitchModel: (model: string) => void;
  onStopTask: (taskId: string) => void;
}

export function PanelBody(props: PanelBodyProps) {
  return (
    <>
      <Show when={props.open === "model"}>
        <ModelPanel
          config={props.modelConfig}
          currentModel={props.currentModel}
          result={props.modelResult}
          onSwitch={props.onSwitchModel}
        />
      </Show>
      <Show when={props.open === "memory"}>
        <MemoryPanel memories={props.memories} />
      </Show>
      <Show when={props.open === "cron"}>
        <CronPanel jobs={props.jobs} />
      </Show>
      <Show when={props.open === "tasks"}>
        <TasksPanel tasks={props.tasks} onStopTask={props.onStopTask} />
      </Show>
      <Show when={props.open === "live"}>
        <LivePanel transport={props.transport} />
      </Show>
      <Show when={props.open === "graph"}>
        <GraphPanel
          transport={props.transport}
          themeKey={props.themeKey}
          onClose={props.onClose}
        />
      </Show>
      <Show when={props.open === "mailbox"}>
        <MailboxPanel transport={props.transport} />
      </Show>
      <Show when={props.open === "mcp"}>
        <McpPanel transport={props.transport} />
      </Show>
      <Show when={props.open === "projects"}>
        <ProjectsPanel
          projects={props.projects}
          activeTab={props.activeCwd}
          activeTabSessionId={props.activeSessionId}
          onOpenHome={props.onOpenHome}
          onOpenProject={props.onOpenProject}
          onSubmitPrompt={props.onSubmitPrompt}
        />
      </Show>
      <Show when={props.open === "diff"}>
        <DiffPanel
          title={props.diff?.title}
          diffText={props.diff?.diff ?? ""}
          onClose={props.onClose}
        />
      </Show>
    </>
  );
}
