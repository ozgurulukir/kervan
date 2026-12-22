/**
 * Graph panel header (#1239): causal/team mode toggle, URN fetch,
 * team badge, split/export/copy/close actions. Split from
 * `GraphPanel.tsx` to keep each module inside the 200-line budget.
 */
import { Show } from "solid-js";
import { IconCheck, IconPanelRight } from "../components/Icons";
import type { GraphController } from "./graphController";
import { sendRpc } from "./panelTransport";
import type { Transport } from "../transport/types";

export function GraphHead(props: {
  graph: GraphController;
  transport: Transport;
  outputEl: () => HTMLElement | undefined;
  onClose?: () => void;
}) {
  const graph = props.graph;
  const fetchTyped = (): void => {
    if (graph.urnInput().trim()) graph.fetchCausal(graph.urnInput().trim());
  };
  return (
    <div class="graph-head">
      <button
        type="button"
        class={graph.mode() === "causal" ? "active" : ""}
        onClick={() => graph.switchMode("causal")}
      >
        Causal
      </button>
      <button
        type="button"
        class={graph.mode() === "team" ? "active" : ""}
        onClick={() => graph.switchMode("team")}
      >
        Team DAG
      </button>
      <Show when={graph.mode() === "causal"}>
        <input
          type="text"
          class="graph-urn-input"
          placeholder={"urn:\u2026 or path"}
          aria-label="Catalog URN or path"
          value={graph.urnInput()}
          onInput={(event) => graph.setUrnInput(event.currentTarget.value)}
          onKeyDown={(event) => {
            if (event.key === "Enter") fetchTyped();
          }}
        />
        <button type="button" onClick={fetchTyped}>
          Fetch
        </button>
      </Show>
      <Show when={graph.mode() === "team"}>
        <button
          type="button"
          onClick={() => sendRpc(props.transport, "teamList")}
        >
          Load teams
        </button>
        <span
          class={"graph-badge" + (graph.teamBadge().active ? " active" : "")}
        >
          {graph.teamBadge().text}
        </span>
      </Show>
      <span class="graph-head-spacer" />
      <button type="button" onClick={() => graph.setFullWidth((v) => !v)}>
        <IconPanelRight size={13} class="kv-inline-icon" />{" "}
        {graph.fullWidth() ? "Dock" : "Split"}
      </button>
      <button type="button" onClick={() => graph.exportSvg(props.outputEl())}>
        Export SVG
      </button>
      <button type="button" onClick={() => graph.copyMermaid()}>
        <Show when={graph.copied()} fallback="Copy mermaid">
          <IconCheck size={13} class="kv-inline-icon" /> Copied
        </Show>
      </button>
      <Show when={props.onClose}>
        <button type="button" onClick={() => props.onClose?.()}>
          Close
        </button>
      </Show>
    </div>
  );
}
