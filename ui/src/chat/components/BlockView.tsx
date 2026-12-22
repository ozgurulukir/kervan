import { Show } from "solid-js";
import {
  IconAlertTriangle,
  IconMessageSquare,
  IconRepeat,
  IconXCircle,
  IconZap,
} from "../../components/Icons";
import type { PermissionDecision, TrustChoice } from "../cardActions";
import { fmtTok } from "../format";
import type { AssistantBlock, ChatTab } from "../types";
import { MarkdownBody } from "./MarkdownBody";
import { PermissionCard } from "./PermissionCard";
import { ToolCard } from "./ToolCard";
import { TrustCard } from "./TrustCard";

export interface BlockViewProps {
  block: AssistantBlock;
  tab: ChatTab;
  onShowDiff?: (title: string, diff: string) => void;
  onShowImage?: (src: string) => void;
  onPermission?: (toolUseId: string, decision: PermissionDecision) => void;
  onTrust?: (key: string, choice: TrustChoice) => void;
}

export function BlockView(props: BlockViewProps) {
  const text = () => (props.block.kind === "text" ? props.block : null);
  const thinking = () => (props.block.kind === "thinking" ? props.block : null);
  const tool = () => (props.block.kind === "tool" ? props.block : null);
  const permission = () =>
    props.block.kind === "permission" ? props.block : null;
  const trust = () => (props.block.kind === "trust" ? props.block : null);
  const loop = () => (props.block.kind === "loop" ? props.block : null);
  const stats = () => (props.block.kind === "stats" ? props.block : null);
  const error = () => (props.block.kind === "error" ? props.block : null);
  const fallback = () =>
    props.block.kind === "model_fallback" ? props.block : null;
  const notice = () => (props.block.kind === "notice" ? props.block : null);
  const disabled = () => props.tab.terminal !== null || !props.tab.connected;

  return (
    <>
      <Show when={text()}>
        {(value) => (
          <MarkdownBody text={value().text} streaming={value().streaming} />
        )}
      </Show>
      <Show when={thinking()}>
        {(value) => (
          <details class="thinking-block" open={value().active}>
            <summary>
              <IconMessageSquare size={12} class="kv-inline-icon" />{" "}
              {value().active ? "Thinking..." : "Thought"}{" "}
              {"(" + Math.round(value().text.length / 4) + " tok)"}
            </summary>
            <div class="thinking-body">{value().text}</div>
          </details>
        )}
      </Show>
      <Show when={tool()}>
        {(value) => (
          <ToolCard
            card={value().card}
            onShowDiff={props.onShowDiff}
            onShowImage={props.onShowImage}
          />
        )}
      </Show>
      <Show when={permission()}>
        {(value) => (
          <PermissionCard
            card={value().card}
            disabled={disabled()}
            onDecision={(decision) =>
              props.onPermission?.(value().card.toolUseId, decision)
            }
          />
        )}
      </Show>
      <Show when={trust()}>
        {(value) => (
          <TrustCard
            card={value().card}
            disabled={disabled()}
            onDecision={(choice) => props.onTrust?.(value().card.key, choice)}
          />
        )}
      </Show>
      <Show when={loop()}>
        {(value) => (
          <div class="loop-header">
            <span class="loop-header-badge">
              <IconRepeat size={12} class="loop-header-icon" />
              <span>{"Loop " + value().loop}</span>
              <Show when={value().toolCount !== undefined}>
                <span class="loop-header-count">
                  {value().toolCount +
                    (value().toolCount === 1 ? " tool" : " tools")}
                </span>
              </Show>
            </span>
          </div>
        )}
      </Show>
      <Show when={stats()}>
        {(value) => (
          <div class="stats-bar">
            <Show when={value().stats.toolCount > 0}>
              <span class="stat stat-tools">
                <IconZap size={12} class="kv-inline-icon" />{" "}
                {value().stats.toolCount +
                  (value().stats.toolCount === 1 ? " tool" : " tools")}
              </span>
            </Show>
            <Show
              when={
                value().stats.inputTokens !== undefined ||
                value().stats.outputTokens !== undefined
              }
            >
              <span class="stat stat-tokens">
                {"\u2191" +
                  fmtTok(value().stats.inputTokens ?? 0) +
                  " \u2193" +
                  fmtTok(value().stats.outputTokens ?? 0)}
              </span>
            </Show>
            <Show when={value().stats.costUsd !== undefined}>
              <span class="stat stat-cost">
                {"$" + (value().stats.costUsd ?? 0).toFixed(4)}
              </span>
            </Show>
            <Show when={value().stats.seconds !== undefined}>
              <span class="stat">
                {(value().stats.seconds ?? 0).toFixed(1) + "s"}
              </span>
            </Show>
          </div>
        )}
      </Show>
      <Show when={error()}>
        {(value) => (
          <div class="msg-error">
            <IconXCircle size={13} class="kv-inline-icon" />{" "}
            {"[" + value().code + "] " + value().message}
          </div>
        )}
      </Show>
      <Show when={fallback()}>
        {(value) => (
          <div class="msg-warning">
            <IconAlertTriangle size={13} class="kv-inline-icon" />{" "}
            {value().from + " \u2192 " + value().to}
          </div>
        )}
      </Show>
      <Show when={notice()}>
        {(value) => <div class="msg-notice">{value().text}</div>}
      </Show>
    </>
  );
}
