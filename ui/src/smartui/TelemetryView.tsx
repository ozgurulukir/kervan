/**
 * Run telemetry (#1238). Per-run tokens/cost over the same rotating
 * feed as the activity feed: subscribes for push updates, polls a
 * refresh every 5 s (rotation merge applied), and releases both in
 * `onCleanup` (store then sends `unwatch`). Rollup headers group
 * their `agents_detail` children; fixture spend draws as its own
 * group with its own totals. The opt-in export bar serializes the
 * same grouped model the panel draws.
 */
import {
  For,
  Show,
  batch,
  createMemo,
  createSignal,
  onCleanup,
  useContext,
} from "solid-js";
import { SmartUIContext } from "./context";
import { ExportBar } from "./ExportBar";
import { field, str } from "./fields";
import { FEED_MAX_ROWS, mergeFeedRows } from "./feed";
import { exportFormats } from "./exportGate";
import {
  TELEMETRY_MAX_ROWS,
  TELEMETRY_PATH,
  TELEMETRY_POLL_MS,
  teleCost,
  teleDuration,
  teleRow,
  teleTime,
  teleTrunc,
  telemetryBar,
  type TeleRow,
} from "./telemetry";
import { teleFixtureTotals, teleGroup, teleRunCount } from "./telemetryGroup";
import { TELE_EXPORT_COLUMNS, teleExportRows } from "./telemetryExport";
import type { FeedEvent, SpecNode } from "./types";

export function Telemetry(props: { node: SpecNode }) {
  const ctx = useContext(SmartUIContext);
  const [rows, setRows] = createSignal<FeedEvent[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [failed, setFailed] = createSignal(false);

  const applyBody = (body: unknown): void => {
    batch(() => {
      setRows((prev) => mergeFeedRows(prev, body, FEED_MAX_ROWS));
      setLoaded(true);
      setFailed(false);
    });
  };

  let pollTimer: unknown = null;
  if (ctx.store) {
    const store = ctx.store;
    const off = store.subscribe(TELEMETRY_PATH, (body) => applyBody(body), {
      tail: TELEMETRY_MAX_ROWS,
    });
    const poll = (): void => {
      store
        .refresh(TELEMETRY_PATH, { tail: TELEMETRY_MAX_ROWS })
        .then((snap) => applyBody(snap.body))
        .catch(() => {
          batch(() => {
            setFailed(true);
            setLoaded(true);
          });
        });
    };
    poll();
    pollTimer = setInterval(poll, TELEMETRY_POLL_MS);
    onCleanup(() => {
      if (pollTimer != null)
        clearInterval(pollTimer as ReturnType<typeof setInterval>);
      off();
    });
  } else {
    batch(() => {
      setFailed(true);
      setLoaded(true);
    });
  }

  const model = createMemo<TeleRow[]>(() =>
    rows()
      .slice(-TELEMETRY_MAX_ROWS)
      .reverse()
      .map((ev) => teleRow(ev))
      .filter((r): r is TeleRow => r !== null),
  );
  const groups = createMemo(() => teleGroup(model()));
  const visibleGroups = createMemo(() => groups().slice(0, TELEMETRY_MAX_ROWS));
  const fixtures = createMemo(() => model().filter((r) => r.isFixture));
  const visibleFixtures = createMemo(() =>
    fixtures().slice(0, TELEMETRY_MAX_ROWS),
  );
  const maxTokens = createMemo(() => {
    let max = 0;
    for (const r of model()) if (r.tokens > max) max = r.tokens;
    return max;
  });
  const runs = createMemo(() => teleRunCount(groups()));
  const chip = createMemo(() => runs() + (runs() === 1 ? " run" : " runs"));
  const formats = createMemo(() => exportFormats(props.node));
  const fixtureTotals = createMemo(() => teleFixtureTotals(fixtures()));

  return (
    <div class="sui-card sui-tone-default sui-feed">
      <div class="sui-feed-head">
        <span class="sui-feed-title">
          {str(field(props.node, "title")) || "Run telemetry"}
        </span>
        <span class="sui-badge sui-tone-info">{chip()}</span>
        <Show when={formats().length}>
          <ExportBar
            panel="telemetry"
            formats={formats()}
            getModel={() => ({
              columns: TELE_EXPORT_COLUMNS,
              rows: teleExportRows(model(), TELEMETRY_MAX_ROWS),
            })}
          />
        </Show>
      </div>
      <div class="sui-timeline">
        <Show
          when={failed()}
          fallback={
            <Show
              when={loaded()}
              fallback={<div class="sui-tl-empty">loading…</div>}
            >
              <Show
                when={model().length}
                fallback={
                  <div class="sui-tl-empty">
                    {str(field(props.node, "emptyText")) || "no runs yet"}
                  </div>
                }
              >
                <For each={visibleGroups()}>
                  {(g) =>
                    g.kind === "rollup" ? (
                      <RollupRow row={g.row} max={maxTokens()} />
                    ) : (
                      <AgentRow row={g.row} max={maxTokens()} />
                    )
                  }
                </For>
                <Show when={fixtures().length}>
                  <FixtureHeader
                    runs={fixtureTotals().runs}
                    cost={fixtureTotals().cost}
                    tokens={fixtureTotals().tokens}
                  />
                  <For each={visibleFixtures()}>
                    {(r) => <FixtureRow row={r} max={maxTokens()} />}
                  </For>
                </Show>
              </Show>
            </Show>
          }
        >
          <div class="sui-tl-empty">Telemetry unavailable.</div>
        </Show>
      </div>
    </div>
  );
}

function TokenBar(props: { tokens: number; max: number }) {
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

function AgentRow(props: { row: TeleRow; max: number }) {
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

function RollupRow(props: { row: TeleRow; max: number }) {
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

function FixtureHeader(props: { runs: number; cost: number; tokens: number }) {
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

function FixtureRow(props: { row: TeleRow; max: number }) {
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
