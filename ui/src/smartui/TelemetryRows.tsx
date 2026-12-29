/**
 * Telemetry row subcomponents (#1344, split out of TelemetryView).
 * Pure presentation over a `TeleRow`: rollup headers, per-agent rows,
 * fixture header/rows, and the shared token bar. All strings render as
 * text nodes; `max` stays a reactive prop so token bars rescale without
 * recreating sibling row DOM.
 */
import { Show } from "solid-js";
import {
  teleCost,
  teleDuration,
  teleTime,
  teleTrunc,
  telemetryBar,
  type TeleRow,
} from "./telemetry";

export function TokenBar(props: { tokens: number; max: number }) {
  return (
    <div
      class="sui-progress"
      style={{ "flex-direction": "row", "align-items": "center", gap: "6px" }}
    >
      <div class="sui-progress-bar" style={{ flex: "1" }}>
        <div
          class="sui-progress-fill sui-tone-accent"
          style={{ width: telemetryBar(props.tokens, props.max) + "%" }}
        />
      </div>
      <span class="sui-tl-when">{String(Number(props.tokens) || 0)}</span>
    </div>
  );
}

export function AgentRow(props: { row: TeleRow; max: number }) {
  const r = props.row;
  return (
    <div class="sui-tl-row">
      <span
        class={"sui-tl-dot " + (r.failed ? "sui-tone-error" : "sui-tone-ok")}
      />
      <div class="sui-tl-body">
        <div class="sui-tl-head">
          <span class="sui-tl-title">{teleTrunc(r.agent)}</span>
          <Show when={r.node}>
            <span class="sui-tl-node">{r.node}</span>
          </Show>
          <Show when={r.failed}>
            <span class="sui-badge sui-tone-error">failed</span>
          </Show>
          <Show when={r.model}>
            <span class="sui-tl-when">{r.model}</span>
          </Show>
          <Show when={r.turns > 0}>
            <span class="sui-tl-when">{r.turns} turns</span>
          </Show>
          <Show when={r.toolCalls !== null}>
            <span class="sui-tl-when">
              {r.toolCalls} {r.toolCalls === 1 ? "tool" : "tools"}
            </span>
          </Show>
          <span class="sui-tl-when">{teleCost(r.cost)}</span>
          <span class="sui-tl-when">{teleDuration(r.ms)}</span>
        </div>
        <TokenBar tokens={r.tokens} max={props.max} />
      </div>
    </div>
  );
}

export function RollupRow(props: { row: TeleRow; max: number }) {
  const r = props.row;
  return (
    <div class="sui-tl-row">
      <span class="sui-tl-dot sui-tone-accent" />
      <div class="sui-tl-body">
        <div class="sui-tl-head">
          <span class="sui-tl-title">team rollup</span>
          <span class="sui-badge sui-tone-accent">
            {(r.agents || "?") + " agents"}
          </span>
          <span class="sui-tl-when">{teleTime(r.ts)}</span>
          <span class="sui-tl-when">{teleCost(r.cost)}</span>
          <span class="sui-tl-when">{teleDuration(r.ms)}</span>
          <Show when={r.success === false}>
            <span class="sui-badge sui-tone-error">failed</span>
          </Show>
        </div>
        <TokenBar tokens={r.tokens} max={props.max} />
      </div>
    </div>
  );
}

export function FixtureHeader(props: {
  runs: number;
  cost: number;
  tokens: number;
}) {
  return (
    <div class="sui-tl-row">
      <span class="sui-tl-dot sui-tone-info" />
      <div class="sui-tl-body">
        <div class="sui-tl-head">
          <span class="sui-badge sui-tone-info">fixture runs</span>
          <span class="sui-tl-when">
            {props.runs + (props.runs === 1 ? " run" : " runs")}
          </span>
          <span class="sui-tl-when">{teleCost(props.cost)}</span>
          <span class="sui-tl-when">{props.tokens} tok</span>
        </div>
      </div>
    </div>
  );
}

export function FixtureRow(props: { row: TeleRow; max: number }) {
  const r = props.row;
  return (
    <div class="sui-tl-row">
      <span
        class={"sui-tl-dot " + (r.failed ? "sui-tone-error" : "sui-tone-ok")}
      />
      <div class="sui-tl-body">
        <div class="sui-tl-head">
          <span class="sui-tl-title">{teleTrunc(r.agent)}</span>
          <span class="sui-badge sui-tone-info">fixture</span>
          <Show when={r.failed}>
            <span class="sui-badge sui-tone-error">failed</span>
          </Show>
          <span class="sui-tl-when">{teleTime(r.ts)}</span>
          <span class="sui-tl-when">{teleCost(r.cost)}</span>
          <span class="sui-tl-when">{teleDuration(r.ms)}</span>
        </div>
        <Show when={r.summary}>
          <div class="sui-tl-detail">{r.summary}</div>
        </Show>
        <TokenBar tokens={r.tokens} max={props.max} />
      </div>
    </div>
  );
}
