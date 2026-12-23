/**
 * Data primitives (#1238): status, list, links, actions, chart.
 * Links pass through `safeHref` (http(s) only); action buttons invoke
 * the host-injected prompt callback from context (the composer seam
 * differs per surface, so it is never hard-wired to a transport frame).
 * The chart is pure CSS bars with a text alternative for screen readers.
 */
import { For, Show, createMemo, useContext } from "solid-js";
import { Dynamic } from "solid-js/web";
import { chartBarHeight } from "./chart";
import { arr, field, recItems, str } from "./fields";
import { SmartUIContext } from "./context";
import { normalizeTone, safeHref } from "./tones";
import type { SpecNode } from "./types";

export { chartBarHeight } from "./chart";

const STATUS_STATES = ["ok", "warn", "error", "info", "running"] as const;
const STATUS_ICONS: Record<string, string> = {
  ok: "✓",
  warn: "!",
  error: "✕",
  info: "i",
  running: "…",
};

export function Status(props: { node: SpecNode }) {
  const items = createMemo(() => recItems(props.node, "items"));
  return (
    <div class="sui-status">
      <For each={items()}>
        {(s) => {
          const raw = typeof s.state === "string" ? s.state.toLowerCase() : "";
          const state = (STATUS_STATES as readonly string[]).includes(raw)
            ? raw
            : "info";
          return (
            <div class="sui-status-row">
              <span class={"sui-dot sui-state-" + state}>
                {STATUS_ICONS[state]}
              </span>
              <span class="sui-status-label">{str(s.label)}</span>
              <Show when={s.detail}>
                <span class="sui-status-detail">{str(s.detail)}</span>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}

export function List(props: { node: SpecNode }) {
  const items = createMemo(() => arr(field(props.node, "items")));
  return (
    <Dynamic
      component={field(props.node, "ordered") ? "ol" : "ul"}
      class="sui-list"
    >
      <For each={items()}>
        {(it) => {
          const o =
            it && typeof it === "object" && !Array.isArray(it)
              ? (it as Record<string, unknown>)
              : { text: it };
          return (
            <li>
              <Show
                when={o.href}
                fallback={<>{o.text == null ? "" : String(o.text)}</>}
              >
                <a href={safeHref(o.href)} target="_blank" rel="noopener">
                  {o.text == null ? "" : String(o.text)}
                </a>
              </Show>
              {o.detail ? " — " + String(o.detail) : ""}
            </li>
          );
        }}
      </For>
    </Dynamic>
  );
}

export function Links(props: { node: SpecNode }) {
  const items = createMemo(() => recItems(props.node, "items"));
  return (
    <div class="sui-links">
      <For each={items()}>
        {(l) => (
          <a
            class="sui-chip"
            href={safeHref(l.href)}
            target="_blank"
            rel="noopener"
          >
            {str(l.label)}
          </a>
        )}
      </For>
    </div>
  );
}

export function Actions(props: { node: SpecNode }) {
  const ctx = useContext(SmartUIContext);
  const items = createMemo(() => recItems(props.node, "items"));
  return (
    <div class="sui-actions">
      <For each={items()}>
        {(a) => (
          <button
            type="button"
            class="sui-btn"
            onClick={() =>
              ctx.onActionPrompt?.(String(a.prompt ?? a.label ?? ""))
            }
          >
            {str(a.label)}
          </button>
        )}
      </For>
    </div>
  );
}

export function Chart(props: { node: SpecNode }) {
  const labels = (): string[] =>
    arr(field(props.node, "labels")).map((l) => String(l));
  const values = (): number[] =>
    arr(field(props.node, "values"))
      .map((v) => Number(v))
      .filter((x) => Number.isFinite(x));
  const tone = (): string => normalizeTone(field(props.node, "tone"), "accent");
  const ariaLabel = (): string => {
    const title = field(props.node, "title")
      ? String(field(props.node, "title")) + " — "
      : "";
    const pts = labels()
      .map((l, i) => l + " " + (values()[i] ?? 0))
      .join(", ");
    return title + "chart, " + values().length + " points: " + pts;
  };
  return (
    <div class="sui-chart" role="img" aria-label={ariaLabel()}>
      <Show when={field(props.node, "title")}>
        <div class="sui-chart-title">{str(field(props.node, "title"))}</div>
      </Show>
      <div class="sui-chart-plot">
        <For each={labels()}>
          {(lb, i) => {
            const v = values()[i()] || 0;
            const max = Math.max(1, ...values());
            return (
              <div class="sui-chart-col">
                <div class="sui-chart-track">
                  <span class="sui-chart-val">{v}</span>
                  <div
                    class={"sui-chart-bar sui-tone-" + tone()}
                    style={{ height: chartBarHeight(v, max) + "%" }}
                    title={lb + ": " + v}
                  />
                </div>
                <span class="sui-chart-lab">{lb}</span>
              </div>
            );
          }}
        </For>
      </div>
    </div>
  );
}
