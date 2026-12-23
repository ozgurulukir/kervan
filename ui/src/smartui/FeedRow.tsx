/**
 * One activity-feed row (#1238): tone dot, time, kind badge, optional
 * trust badge + node badge, one-line summary (`{% %}` substituted
 * against the event itself, as in the vanilla renderer), and the
 * opt-in reaction bar. All strings render as text nodes.
 */
import { Show } from "solid-js";
import {
  feedSummary,
  feedTime,
  feedTone,
  feedTrustBadge,
  nodeBadge,
} from "./feed";
import { ReactionBar } from "./ReactionBar";
import { reactionKey, type ReactionValue } from "./reactions";
import { substInline } from "./subst";
import type { FeedEvent } from "./types";

export function FeedRow(props: {
  ev: FeedEvent;
  reactionsOn: boolean;
  reaction?: ReactionValue | string;
  onReact: (key: string, value: ReactionValue) => void;
}) {
  const ev = props.ev;
  const tone = feedTone(ev);
  const trust = feedTrustBadge(ev);
  return (
    <div class="sui-tl-item">
      <span class={"sui-tl-dot sui-tone-" + tone} />
      <div class="sui-tl-body">
        <div class="sui-tl-line">
          <span class="sui-tl-time">{feedTime(ev.ts)}</span>
          <span class={"sui-badge sui-tone-" + tone}>
            {ev.kind ? String(ev.kind) : "event"}
          </span>
          <Show when={trust}>
            {(b) => (
              <span class={"sui-badge sui-tone-" + tone} title={b().tooltip}>
                {b().icon}
              </span>
            )}
          </Show>
          <Show when={ev.node}>
            <span class="sui-tl-node">{nodeBadge(ev.node)}</span>
          </Show>
        </div>
        <div class="sui-tl-summary">{substInline(feedSummary(ev), ev)}</div>
      </div>
      <Show when={props.reactionsOn}>
        <ReactionBar
          value={props.reaction}
          reactionKey={reactionKey(ev)}
          onToggle={props.onReact}
        />
      </Show>
    </div>
  );
}
