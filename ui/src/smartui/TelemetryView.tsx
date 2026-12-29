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
  teleRow,
  type TeleRow,
} from "./telemetry";
import { teleFixtureTotals, teleGroup, teleRunCount } from "./telemetryGroup";
import { TELE_EXPORT_COLUMNS, teleExportRows } from "./telemetryExport";
import {
  AgentRow,
  FixtureHeader,
  FixtureRow,
  RollupRow,
} from "./TelemetryRows";
import { useFeedData } from "./useFeedData";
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

  useFeedData({
    store: ctx.store,
    path: TELEMETRY_PATH,
    maxRows: TELEMETRY_MAX_ROWS,
    pollMs: TELEMETRY_POLL_MS,
    onBody: applyBody,
    onFailure: () => {
      setFailed(true);
      setLoaded(true);
    },
  });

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
