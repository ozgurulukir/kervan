/**
 * Graph & DAG visualizer (#1239, successor of `graphVisualizer.js`
 * #770/#768): causal catalog graph with a seq scrubber, team DAG
 * with live `teamEvent` statuses, pan/zoom canvas, node inspector,
 * SVG export and mermaid-source copy. State/subscriptions live in
 * `graphController.ts`; this component
 * is the layout plus pan/zoom. Mermaid loads lazily and every SVG
 * is sanitized fail-closed before reaching the DOM.
 */
import { Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import type { Transport } from "../transport/types";
import { createGraphController } from "./graphController";
import { GraphHead } from "./GraphHead";
import { GraphInspector } from "./GraphInspectorView";
import { GraphScrubber } from "./GraphScrubber";
import {
  vendorMermaidLoader,
  type MermaidLoader,
  type SvgSanitizer,
} from "./svgSanitize";
export function GraphPanel(props: {
  transport: Transport;
  loadMermaid?: MermaidLoader;
  sanitizer?: SvgSanitizer | null;
  /** Change to re-render the current diagram (host theme switch). */
  themeKey?: string;
  onClose?: () => void;
}) {
  const graph = createGraphController(
    props.transport,
    props.loadMermaid ?? vendorMermaidLoader(),
    props.sanitizer,
  );
  onCleanup(() => graph.dispose());
  const [transform, setTransform] = createSignal({ scale: 1, x: 0, y: 0 });
  const [dragging, setDragging] = createSignal(false);
  let viewportRef: HTMLDivElement | undefined;
  let canvasRef: HTMLDivElement | undefined;
  let outputRef: HTMLDivElement | undefined;
  let dragStart = { x: 0, y: 0 };
  createEffect(() => {
    const tr = transform();
    if (canvasRef)
      canvasRef.style.transform =
        "translate(" + tr.x + "px, " + tr.y + "px) scale(" + tr.scale + ")";
  });
  let lastThemeKey: string | undefined;
  createEffect(() => {
    const key = props.themeKey;
    if (key !== lastThemeKey) {
      lastThemeKey = key;
      if (key !== undefined && graph.mermaidCode())
        void graph.renderDiagram(graph.mermaidCode());
    }
  });
  const clampScale = (v: number): number => Math.min(4, Math.max(0.2, v));
  onMount(() => {
    const viewport = viewportRef;
    if (!viewport) return;
    const onWheel = (event: WheelEvent): void => {
      event.preventDefault();
      const factor = event.deltaY < 0 ? 1.15 : 0.85;
      setTransform((tr) => ({ ...tr, scale: clampScale(tr.scale * factor) }));
    };
    const onMove = (event: MouseEvent): void => {
      if (!dragging()) return;
      setTransform((tr) => ({
        ...tr,
        x: event.clientX - dragStart.x,
        y: event.clientY - dragStart.y,
      }));
    };
    const onUp = (): void => {
      setDragging(false);
    };
    viewport.addEventListener("wheel", onWheel, { passive: false });
    window.addEventListener("mousemove", onMove);
    window.addEventListener("mouseup", onUp);
    onCleanup(() => {
      viewport.removeEventListener("wheel", onWheel);
      window.removeEventListener("mousemove", onMove);
      window.removeEventListener("mouseup", onUp);
    });
  });
  return (
    <div class={"graph-panel" + (graph.fullWidth() ? " full-width" : "")}>
      <GraphHead
        graph={graph}
        transport={props.transport}
        outputEl={() => outputRef}
        onClose={props.onClose}
      />
      <Show when={graph.mode() === "causal"}>
        <GraphScrubber
          minSeq={graph.minSeq()}
          maxSeq={graph.maxSeq()}
          currentSeq={graph.currentSeq()}
          timestamp={graph.scrubTimestamp()}
          disabled={!graph.urn()}
          onScrub={graph.dispatchScrub}
          onPrev={() => {
            const cur = graph.currentSeq() ?? graph.maxSeq();
            if (cur > graph.minSeq()) graph.dispatchScrub(cur - 1);
          }}
          onNext={() => {
            const cur = graph.currentSeq() ?? graph.maxSeq();
            if (cur < graph.maxSeq()) graph.dispatchScrub(cur + 1);
          }}
          onLive={() => {
            if (graph.urn()) graph.fetchCausal(graph.urn());
          }}
        />
      </Show>
      <div
        class={"graph-canvas-viewport" + (dragging() ? " dragging" : "")}
        ref={(el) => (viewportRef = el)}
        onDblClick={() => setTransform({ scale: 1, x: 0, y: 0 })}
        onMouseDown={(event) => {
          const target = event.target as Element;
          if (
            target.closest(".graph-zoom-controls") ||
            target.closest(".graph-inspector-drawer")
          )
            return;
          dragStart = {
            x: event.clientX - transform().x,
            y: event.clientY - transform().y,
          };
          setDragging(true);
        }}
      >
        <div class="graph-canvas-container" ref={(el) => (canvasRef = el)}>
          <div
            class="graph-mermaid-output"
            ref={(el) => (outputRef = el)}
            onClick={(event) => graph.onOutputClick(event)}
          >
            <Show
              when={graph.svgHtml()}
              fallback={
                <Show
                  when={graph.errorText()}
                  fallback={
                    <div class="graph-empty-state">
                      {graph.emptyText() ??
                        "Enter a URN and fetch, or load a team."}
                    </div>
                  }
                >
                  <div class="panel-error">{graph.errorText()}</div>
                  <pre class="graph-source">{graph.mermaidCode()}</pre>
                </Show>
              }
            >
              {/* Sanitized fail-closed by renderDiagramSvg before this sink. */}
              <div innerHTML={graph.svgHtml() ?? undefined} />
            </Show>
          </div>
        </div>
        <div class="graph-zoom-controls">
          <button
            type="button"
            aria-label="Zoom in"
            onClick={() =>
              setTransform((tr) => ({
                ...tr,
                scale: clampScale(tr.scale * 1.2),
              }))
            }
          >
            +
          </button>
          <button
            type="button"
            aria-label="Zoom out"
            onClick={() =>
              setTransform((tr) => ({
                ...tr,
                scale: clampScale(tr.scale / 1.2),
              }))
            }
          >
            {"\u2212"}
          </button>
          <button
            type="button"
            aria-label="Reset zoom"
            onClick={() => setTransform({ scale: 1, x: 0, y: 0 })}
          >
            {"\u2316"}
          </button>
        </div>
      </div>
      <GraphInspector
        model={graph.inspector()}
        onClose={() => graph.setInspector(null)}
      />
    </div>
  );
}
