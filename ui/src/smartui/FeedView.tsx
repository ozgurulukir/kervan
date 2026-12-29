/**
 * Activity feed (#1238). Live fleet timeline over the Transport data
 * channel: subscribes to `events/live.jsonl` for push updates and
 * polls a refresh every 5 s as the change-gated fallback (rotation
 * merge keeps history across rollover). `onCleanup` clears the timer
 * and unsubscribes — the store then sends `unwatch`. The tier-1
 * filter toolbar (`"searchable": true`) and reaction thumbs
 * (`"reactions": true`) are opt-in, exactly as in the vanilla panel:
 * absent, the head and rows render precisely as before.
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
import { createStore, reconcile, unwrap } from "solid-js/store";
import { SmartUIContext } from "./context";
import { FeedFilterTools } from "./FeedFilterTools";
import { FeedRow } from "./FeedRow";
import { useMailboxDelivered, wakeChipLabel } from "./feedEffects";
import { field, str } from "./fields";
import {
  FEED_MAX_ROWS,
  FEED_PATH,
  FEED_POLL_MS,
  FEED_SEARCH_DEBOUNCE_MS,
  mergeFeedRows,
} from "./feed";
import { feedEmptyText, feedFilterActive, feedView } from "./feedFilter";
import {
  REACTION_NS,
  feedStorage,
  loadReactions,
  reactionKey,
  reactionValue,
  saveReactions,
  type ReactionValue,
} from "./reactions";
import { useFeedData } from "./useFeedData";
import type { FeedEvent, FeedFilterState, SpecNode } from "./types";

export { recordSeenId, SEEN_MAIL_MAX } from "./feedSeen";

export function Feed(props: { node: SpecNode }) {
  const ctx = useContext(SmartUIContext);
  const searchable = (): boolean => field(props.node, "searchable") === true;
  const reactionsOn = (): boolean => field(props.node, "reactions") === true;

  const [rows, setRows] = createSignal<FeedEvent[]>([]);
  const [filter, setFilter] = createSignal<FeedFilterState>({
    q: "",
    kind: "",
    tone: "",
  });
  const [loaded, setLoaded] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [reactions, setReactions] = createStore<
    Record<string, ReactionValue | undefined>
  >(loadReactions(feedStorage()));

  const applyBody = (body: unknown): void => {
    batch(() => {
      setRows((prev) => mergeFeedRows(prev, body, FEED_MAX_ROWS));
      setLoaded(true);
      setFailed(false);
    });
  };

  useFeedData({
    store: ctx.store,
    path: FEED_PATH,
    maxRows: FEED_MAX_ROWS,
    pollMs: FEED_POLL_MS,
    onBody: applyBody,
    onFailure: () => {
      setFailed(true);
      setLoaded(true);
    },
  });

  if (reactionsOn()) {
    const onStorage = (e: StorageEvent): void => {
      if (e.key && e.key !== REACTION_NS) return;
      setReactions(reconcile(loadReactions(feedStorage())));
    };
    window.addEventListener("storage", onStorage);
    onCleanup(() => window.removeEventListener("storage", onStorage));
  }
  let searchTimer: unknown = null;
  onCleanup(() => {
    if (searchTimer != null)
      clearTimeout(searchTimer as ReturnType<typeof setTimeout>);
  });

  const onReact = (key: string, value: ReactionValue): void => {
    if (!key) return;
    const want = reactionValue(value);
    if (!want) return;
    const nextVal = reactions[key] === want ? undefined : want;
    setReactions(key, nextVal);
    saveReactions(feedStorage(), REACTION_NS, unwrap(reactions));
  };

  const view = createMemo(() => feedView(rows(), filter()));
  const active = createMemo(() => feedFilterActive(filter()));
  const win = createMemo(() => (active() ? feedView(rows(), "") : view()));
  const hidden = createMemo(() => win().length - view().length);
  const wakeChip = wakeChipLabel(win);
  useMailboxDelivered(win);

  const onSearchInput = (value: string): void => {
    if (searchTimer != null)
      clearTimeout(searchTimer as ReturnType<typeof setTimeout>);
    searchTimer = setTimeout(() => {
      setFilter((f) => ({ ...f, q: value }));
    }, FEED_SEARCH_DEBOUNCE_MS);
  };

  return (
    <div class="sui-card sui-tone-default sui-feed">
      <div class="sui-feed-head">
        <span class="sui-feed-title">
          {str(field(props.node, "title")) || "Fleet activity"}
        </span>
        <span class="sui-badge sui-tone-accent">{wakeChip()}</span>
        <Show when={searchable()}>
          <FeedFilterTools
            node={props.node}
            filter={filter()}
            setFilter={setFilter}
            onSearchInput={onSearchInput}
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
                when={view().length}
                fallback={
                  <div class="sui-tl-empty">
                    {feedEmptyText(
                      view().length,
                      hidden(),
                      field(props.node, "emptyText"),
                    )}
                  </div>
                }
              >
                <For each={view()}>
                  {(ev) => (
                    <FeedRow
                      ev={ev}
                      reactionsOn={reactionsOn()}
                      reaction={reactions[reactionKey(ev)]}
                      onReact={onReact}
                    />
                  )}
                </For>
              </Show>
            </Show>
          }
        >
          <div class="sui-tl-empty">Event feed unavailable.</div>
        </Show>
      </div>
    </div>
  );
}
