/**
 * Memory / Cron / Background-Tasks / History list panels (#1239,
 * successors of the renderers in `panels.js` #726).
 *
 * Presentational by design, exactly like the legacy
 * `renderMemoryPanel(memories)` shape: the host routes the
 * `memoryList` / `cronList` / `taskList` `rpcResult` replies into
 * these props over its `Transport`, and the history tail goes back
 * through the injected `onTail` callback. Every field renders as a
 * text node.
 */
import { For, Show, createSignal } from "solid-js";
import {
  cronRowModel,
  historyCount,
  memoryRowModel,
  taskRowModel,
  taskStatusColor,
  type BackgroundTask,
  type CronJob,
  type MemoryEntry,
} from "./panels";

export function MemoryPanel(props: { memories: readonly MemoryEntry[] }) {
  return (
    <div class="panel-list">
      <Show
        when={props.memories.length > 0}
        fallback={<div class="panel-empty">No memories</div>}
      >
        <For each={props.memories}>
          {(memory) => {
            const row = memoryRowModel(memory);
            return (
              <div class="panel-item">
                <div class="panel-item-text">
                  <div>{row.text}</div>
                  <div class="panel-item-id">{row.idLine}</div>
                </div>
              </div>
            );
          }}
        </For>
      </Show>
    </div>
  );
}

export function CronPanel(props: { jobs: readonly CronJob[] }) {
  return (
    <div class="panel-list">
      <Show
        when={props.jobs.length > 0}
        fallback={<div class="panel-empty">No cron jobs</div>}
      >
        <For each={props.jobs}>
          {(job) => {
            const row = cronRowModel(job);
            return (
              <div class="panel-item">
                <div class="panel-item-text">
                  <div>{row.name}</div>
                  <div class="panel-item-id">
                    {row.schedule} {"\u00B7"}{" "}
                    <span
                      style={{
                        color: row.enabled ? "var(--green)" : "var(--red)",
                      }}
                    >
                      {row.enabled ? "enabled" : "disabled"}
                    </span>
                  </div>
                  <div class="panel-item-id panel-item-prompt">
                    {row.promptPreview}
                  </div>
                </div>
              </div>
            );
          }}
        </For>
      </Show>
    </div>
  );
}

export function TasksPanel(props: {
  tasks: readonly BackgroundTask[];
  onStopTask?: (taskId: string) => void;
}) {
  return (
    <div class="panel-list">
      <Show
        when={props.tasks.length > 0}
        fallback={<div class="panel-empty">No background tasks</div>}
      >
        <For each={props.tasks}>
          {(task) => {
            const row = taskRowModel(task);
            return (
              <div class="panel-item">
                <div class="panel-item-text">
                  <div>{row.description}</div>
                  <div class="panel-item-id">
                    {row.id} {"\u00B7"}{" "}
                    <span style={{ color: taskStatusColor(row.tone) }}>
                      {row.status}
                    </span>
                  </div>
                </div>
                <div class="panel-item-actions">
                  <Show when={row.canStop}>
                    <button
                      type="button"
                      class="btn-danger"
                      onClick={() => props.onStopTask?.(row.id)}
                    >
                      Stop
                    </button>
                  </Show>
                </div>
              </div>
            );
          }}
        </For>
      </Show>
    </div>
  );
}

export function HistoryPanel(props: { onTail: (count: number) => void }) {
  const [count, setCount] = createSignal("50");
  const load = (): void => props.onTail(historyCount(count()));
  return (
    <div class="panel-list">
      <div class="panel-empty">Conversation history loads on demand.</div>
      <div class="history-controls">
        <label>
          Count:{" "}
          <input
            type="number"
            value={count()}
            onInput={(event) => setCount(event.currentTarget.value)}
          />
        </label>{" "}
        <button type="button" onClick={load}>
          Load
        </button>
      </div>
    </div>
  );
}
