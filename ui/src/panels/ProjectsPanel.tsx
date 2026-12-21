/**
 * Registered-projects sidebar (#1239, successor of
 * `projectsPanel.js` #788/#868/#869).
 *
 * A row is a promise that a tab can open: a missing workspace is
 * labelled `not openable`, `aria-disabled`, and given no click
 * handler. Mutations go through the injected slash-bridge callback
 * (`onSubmitPrompt`) exactly as the legacy panel did — `projectsNew`
 * is a durable mutator deliberately kept off the RPC allowlist.
 * The trust chip is a sibling of the project name, never a child
 * (a dim is `opacity`, which composites the subtree).
 */
import { For, Show, createMemo, createSignal } from "solid-js";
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
    const model = projectRowModel(p, props.activeTab);
    const badge = trustBadge(p);
    return (
      <div
        class={
          "project-item" +
          (model.isActive ? " active" : "") +
          (model.isMissing ? " is-unopenable" : "") +
          (model.isMissing && deadCollapsed() ? " is-collapsed" : "")
        }
        data-cwd={model.cwd}
        aria-disabled={model.isMissing ? "true" : undefined}
        title={
          model.isMissing
            ? "Not openable from the daemon: " + model.cwd
            : undefined
        }
        role={model.isMissing ? undefined : "button"}
        tabindex={model.isMissing ? undefined : 0}
        onClick={() => {
          if (!model.isMissing) props.onOpenProject?.(p);
        }}
        onKeyDown={(event) => {
          if (model.isMissing) return;
          if (event.key === "Enter" || event.key === " ") {
            event.preventDefault();
            props.onOpenProject?.(p);
          }
        }}
      >
        <div class="proj-name">{model.name}</div>
        <Show when={model.isMissing}>
          <span class="proj-unopenable">not openable</span>
        </Show>
        <div class="proj-path">{model.shortenedCwd}</div>
        <Show when={badge}>
          {(b) => (
            <span class={b().className} title={b().title}>
              {b().label}
            </span>
          )}
        </Show>
        <button
          type="button"
          class="project-remove"
          disabled={model.removeBlocked}
          title={model.removeTitle}
          aria-label={model.removeLabel}
          onClick={(event) => {
            event.stopPropagation();
            removeProject(p, model);
          }}
        >
          {"\u00D7"}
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
        <div class="proj-name">{"\u{1F3E0} Home HQ"}</div>
        <div class="proj-path">Central Orchestrator</div>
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
            {"\u26A0 " + partition().dead.length + " not openable"}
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
