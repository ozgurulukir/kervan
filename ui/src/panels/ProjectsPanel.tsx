/**
 * Registered-projects sidebar (#1239, successor of
 * `projectsPanel.js` #788/#868/#869).
 */
import { For, Show, createMemo, createSignal } from "solid-js";
import { IconClose, IconHome } from "../components/Icons";
import {
  homeIsActive,
  partitionProjects,
  projectRowModel,
  pruneCommand,
  pruneConfirmMessage,
  removeCommand,
  removeConfirmMessage,
  type ProjectEntry,
  type ProjectRowModel,
} from "./projects";
import { ProjectNewWorkspace } from "./ProjectNewWorkspace";
import { trustBadge } from "./projectsTrust";

export interface ProjectsPanelProps {
  projects: readonly ProjectEntry[];
  activeTab?: string | null;
  activeTabSessionId?: string | null;
  onOpenHome?: () => void;
  onOpenProject?: (project: ProjectEntry) => void;
  /** Slash bridge; return `false` when not connected. */
  onSubmitPrompt?: (command: string) => boolean | void;
  confirmAction?: (message: string) => boolean;
}

function defaultConfirm(message: string): boolean {
  return typeof window !== "undefined" && typeof window.confirm === "function"
    ? window.confirm(message)
    : true;
}

function initialOf(name: string): string {
  const ch = name.trim().charAt(0);
  return ch ? ch.toUpperCase() : "P";
}

export function ProjectsPanel(props: ProjectsPanelProps) {
  const ask = (message: string): boolean =>
    (props.confirmAction ?? defaultConfirm)(message);
  const [deadCollapsed, setDeadCollapsed] = createSignal(true);

  const partition = createMemo(() => partitionProjects(props.projects));
  const isHomeActive = () =>
    homeIsActive(props.activeTab, props.activeTabSessionId);

  const submit = (command: string): boolean => {
    if (!props.onSubmitPrompt) return false;
    return props.onSubmitPrompt(command) !== false;
  };

  const removeProject = (p: ProjectEntry, model: ProjectRowModel): void => {
    if (model.removeBlocked || !props.onSubmitPrompt) return;
    if (!ask(removeConfirmMessage(p))) return;
    submit(removeCommand(p));
  };

  const pruneDead = (): void => {
    if (!props.onSubmitPrompt) return;
    if (!ask(pruneConfirmMessage(partition().dead.length))) return;
    submit(pruneCommand());
  };

  const row = (p: ProjectEntry) => {
    const model = createMemo(() => projectRowModel(p, props.activeTab));
    const badge = trustBadge(p);
    return (
      <div
        class={
          "project-item" +
          (model().isActive ? " active" : "") +
          (model().isMissing ? " is-unopenable" : "") +
          (model().isMissing && deadCollapsed() ? " is-collapsed" : "")
        }
        data-cwd={model().cwd}
        aria-disabled={model().isMissing ? "true" : undefined}
        title={
          model().isMissing
            ? "Not openable from the daemon: " + model().cwd
            : model().cwd
        }
        role={model().isMissing ? undefined : "button"}
        tabindex={model().isMissing ? undefined : 0}
        onClick={() => {
          if (!model().isMissing) props.onOpenProject?.(p);
        }}
        onKeyDown={(event) => {
          if (model().isMissing) return;
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            props.onOpenProject?.(p);
          }
        }}
      >
        <span class="proj-badge" aria-hidden="true">
          {initialOf(model().name)}
        </span>
        <div class="proj-body">
          <div class="proj-head">
            <span class="proj-name">{model().name}</span>
            <Show when={model().isMissing}>
              <span class="proj-unopenable">missing</span>
            </Show>
            <Show when={badge}>
              {(b) => (
                <span class={b().className} title={b().title}>
                  {b().label}
                </span>
              )}
            </Show>
          </div>
          <div class="proj-path">{model().shortenedCwd}</div>
        </div>
        <button
          type="button"
          class="project-remove"
          disabled={model().removeBlocked}
          title={model().removeTitle}
          aria-label={model().removeLabel}
          onClick={(event) => {
            event.stopPropagation();
            removeProject(p, model());
          }}
        >
          <IconClose size={13} />
        </button>
      </div>
    );
  };

  return (
    <div class="projects-panel">
      <div
        class={"project-item" + (isHomeActive() ? " active" : "")}
        data-cwd="__home__"
        role="button"
        tabindex={0}
        onClick={() => props.onOpenHome?.()}
        onKeyDown={(event) => {
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            props.onOpenHome?.();
          }
        }}
      >
        <span class="proj-badge is-home" aria-hidden="true">
          <IconHome size={12} />
        </span>
        <div class="proj-body">
          <div class="proj-head">
            <span class="proj-name">Home HQ</span>
          </div>
          <div class="proj-path">Central Orchestrator</div>
        </div>
      </div>
      <Show when={partition().gateOff}>
        {(line) => <div class="project-gate-off">{line()}</div>}
      </Show>
      <For each={partition().live}>{(p) => row(p)}</For>
      <Show when={partition().dead.length > 0}>
        <div
          class="project-dead-summary"
          role="button"
          tabindex={0}
          onClick={() => setDeadCollapsed((v) => !v)}
          onKeyDown={(event) => {
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              setDeadCollapsed((v) => !v);
            }
          }}
        >
          <span class="project-dead-count">
            {partition().dead.length + " not openable"}
          </span>
          <button
            type="button"
            class="project-prune"
            title="Unregister every workspace this daemon cannot open"
            onClick={(event) => {
              event.stopPropagation();
              pruneDead();
            }}
          >
            {"Remove " + partition().dead.length}
          </button>
        </div>
        <For each={partition().dead}>{(p) => row(p)}</For>
      </Show>
      <Show when={props.onSubmitPrompt}>
        <ProjectNewWorkspace
          onSubmitPrompt={(command) => props.onSubmitPrompt?.(command)}
        />
      </Show>
    </div>
  );
}
