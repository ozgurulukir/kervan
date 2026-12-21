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
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  useContext,
} from "solid-js";
import { SmartUIContext } from "./context";
import { field, str } from "./fields";
import {
  FEED_KIND_OPTIONS,
  FEED_MAX_ROWS,
  FEED_PATH,
  FEED_POLL_MS,
  FEED_SEARCH_DEBOUNCE_MS,
  FEED_TONE_OPTIONS,
  mergeFeedRows,
  wakeAge,
} from "./feed";
import { feedEmptyText, feedFilterActive, feedView } from "./feedFilter";
import { FeedRow } from "./FeedRow";
import {
  REACTION_NS,
  feedStorage,
  loadReactions,
  saveReactions,
  toggleReaction,
  type ReactionValue,
} from "./reactions";
import type { FeedEvent, FeedFilterState, SpecNode } from "./types";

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
  const [reactions, setReactions] = createSignal(loadReactions(feedStorage()));

  const applyBody = (body: unknown): void => {
    setRows((prev) => mergeFeedRows(prev, body, FEED_MAX_ROWS));
    setLoaded(true);
    setFailed(false);
  };

  let pollTimer: unknown = null;
  let searchTimer: unknown = null;
  let offStorage: (() => void) | null = null;

  if (ctx.store) {
    const store = ctx.store;
    const off = store.subscribe(FEED_PATH, (body) => applyBody(body), {
      tail: FEED_MAX_ROWS,
    });
    const poll = (): void => {
      store
        .refresh(FEED_PATH, { tail: FEED_MAX_ROWS })
        .then((snap) => applyBody(snap.body))
        .catch(() => {
          setFailed(true);
          setLoaded(true);
        });
    };
    poll();
    pollTimer = setInterval(poll, FEED_POLL_MS);
    onCleanup(() => {
      if (pollTimer != null)
        clearInterval(pollTimer as ReturnType<typeof setInterval>);
      off();
    });
  } else {
    setFailed(true);
    setLoaded(true);
  }

  if (reactionsOn()) {
    const onStorage = (e: StorageEvent): void => {
      if (e.key && e.key !== REACTION_NS) return;
      setReactions(loadReactions(feedStorage()));
    };
    window.addEventListener("storage", onStorage);
    offStorage = () => window.removeEventListener("storage", onStorage);
    onCleanup(() => offStorage?.());
  }
  onCleanup(() => {
    if (searchTimer != null)
      clearTimeout(searchTimer as ReturnType<typeof setTimeout>);
  });

  const onReact = (key: string, value: ReactionValue): void => {
    const next = toggleReaction(reactions(), key, value);
    setReactions(next);
    saveReactions(feedStorage(), REACTION_NS, next);
  };

  const view = createMemo(() => feedView(rows(), filter()));
  const active = createMemo(() => feedFilterActive(filter()));
  const win = createMemo(() => (active() ? feedView(rows(), "") : view()));
  const hidden = createMemo(() => win().length - view().length);
  const wakeChip = createMemo(() => {
    let latest: FeedEvent | null = null;
    for (const ev of win()) {
      if (
        ev.kind === "session.wake" &&
        (!latest || String(ev.ts) > String(latest.ts))
      ) {
        latest = ev;
      }
    }
    const age = latest ? wakeAge(latest.ts) : null;
    return age ? "last wake " + age : "no wake seen";
  });

  // mailbox.delivered correlation ids → host refresh hook (parity).
  const seenMail = new Set<string>();
  createEffect(() => {
    const fresh: string[] = [];
    for (const ev of win()) {
      if (ev.kind === "mailbox.delivered" && ev.correlation_id) {
        const id = String(ev.correlation_id);
        if (!seenMail.has(id)) {
          seenMail.add(id);
          fresh.push(id);
        }
      }
    }
    if (fresh.length) {
      try {
        document.dispatchEvent(
          new CustomEvent("kervan:mailbox-delivered", {
            detail: { ids: fresh },
          }),
        );
      } catch {
        // No CustomEvent — the host panel's own timer still refreshes.
      }
    }
  });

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
          <div class="sui-feed-tools">
            <input
              type="search"
              class="sui-feed-search"
              placeholder={
                str(field(props.node, "searchPlaceholder")) || "Filter events…"
              }
              aria-label={
                str(field(props.node, "searchLabel")) || "Filter feed events"
              }
              onInput={(e) => onSearchInput(e.currentTarget.value)}
            />
            <select
              class="sui-feed-kind"
              aria-label={
                str(field(props.node, "kindLabel")) || "Filter by event kind"
              }
              onChange={(e) =>
                setFilter((f) => ({ ...f, kind: e.currentTarget.value }))
              }
            >
              <option value="">
                {str(field(props.node, "anyKindLabel")) || "All kinds"}
              </option>
              <For each={FEED_KIND_OPTIONS}>
                {(o) => <option value={o.value}>{o.label}</option>}
              </For>
            </select>
            <div class="sui-feed-tones">
              <For each={FEED_TONE_OPTIONS}>
                {(t) => (
                  <button
                    type="button"
                    class={"sui-feed-tone sui-tone-" + t.value}
                    aria-pressed={filter().tone === t.value}
                    onClick={() =>
                      setFilter((f) => ({
                        ...f,
                        tone: f.tone === t.value ? "" : t.value,
                      }))
                    }
                  >
                    {t.label}
                  </button>
                )}
              </For>
            </div>
          </div>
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
                      map={reactions()}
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
