import { For, Show, createMemo, useContext } from "solid-js";
import { SmartUI, SmartUIContext } from "../../smartui";
import { renderMarkdown } from "../markdown";
import { splitSmartuiSegments } from "../smartuiSegments";
import { collectDefinitions, findSafeSettleIndex } from "../streamUx";

export interface MarkdownBodyProps {
  text: string;
  streaming?: boolean;
  class?: string;
}

interface SettledChunk {
  nodes: Node[];
}

interface StreamingState {
  settled: string;
  chunks: SettledChunk[];
  definitions: string;
}

/**
 * Parses DOMPurify-sanitized HTML into direct child nodes so settled chunks
 * and the active tail remain siblings inside `.msg-body` (preserving CSS
 * rules such as `.msg-body p + p` without wrapper divs).
 */
function htmlToNodes(html: string): Node[] {
  if (!html) return [];
  const template = document.createElement("template");
  template.innerHTML = html;
  return Array.from(template.content.childNodes);
}

/**
 * Incremental streaming markdown body: splits at the safe blank-line boundary
 * (`findSafeSettleIndex`) so settled chunks are scanned and parsed once and
 * their DOM nodes stay mounted while only the active tail re-renders.
 */
function StreamingMarkdownBody(props: { text: string; class?: string }) {
  const stream = createMemo<StreamingState>(
    (prev) => {
      const text = props.text;
      if (prev.settled.length > 0 && text.startsWith(prev.settled)) {
        const rel = findSafeSettleIndex(text.slice(prev.settled.length));
        if (rel === 0) return prev;
        const delta = text.slice(
          prev.settled.length,
          prev.settled.length + rel,
        );
        // Earlier definitions must win over redefinitions in this delta, as in
        // a full-document parse.
        const source = prev.definitions
          ? prev.definitions + "\n\n" + delta
          : delta;
        const nodes = htmlToNodes(renderMarkdown(source, { plain: true }));
        const settled = prev.settled + delta;
        const defs = collectDefinitions(delta);
        const definitions = defs
          ? prev.definitions + "\n" + defs
          : prev.definitions;
        return nodes.length > 0
          ? { settled, chunks: [...prev.chunks, { nodes }], definitions }
          : { settled, chunks: prev.chunks, definitions };
      }
      const idx = findSafeSettleIndex(text);
      if (idx === 0) {
        return prev.settled.length === 0
          ? prev
          : { settled: "", chunks: [], definitions: "" };
      }
      const settled = text.slice(0, idx);
      const nodes = htmlToNodes(renderMarkdown(settled, { plain: true }));
      return {
        settled,
        chunks: nodes.length > 0 ? [{ nodes }] : [],
        definitions: collectDefinitions(settled),
      };
    },
    { settled: "", chunks: [], definitions: "" },
  );

  const tailNodes = createMemo(() => {
    const state = stream();
    const tail = props.text.slice(state.settled.length);
    if (tail.length === 0) return [];
    // Definitions render to nothing in marked but resolve references in the tail.
    const source = state.definitions ? state.definitions + "\n\n" + tail : tail;
    return htmlToNodes(renderMarkdown(source, { plain: true }));
  });

  return (
    <div class={props.class ?? "msg-body"}>
      <For each={stream().chunks}>{(chunk) => chunk.nodes}</For>
      {tailNodes()}
    </div>
  );
}

function StaticMarkdownBody(props: { text: string; class?: string }) {
  const hostCtx = useContext(SmartUIContext);
  const segments = createMemo(() => splitSmartuiSegments(props.text));
  const isSingleMarkdown = createMemo(() => {
    const list = segments();
    return list.length === 1 && list[0]?.kind === "markdown";
  });

  return (
    <Show
      when={!isSingleMarkdown()}
      fallback={
        <div
          class={props.class ?? "msg-body"}
          innerHTML={renderMarkdown(props.text)}
        />
      }
    >
      <div class={props.class ?? "msg-body"}>
        <For each={segments()}>
          {(seg) =>
            seg.kind === "smartui" ? (
              <SmartUI
                spec={seg.spec}
                transport={hostCtx.transport}
                store={hostCtx.store}
                onActionPrompt={hostCtx.onActionPrompt}
              />
            ) : (
              <div innerHTML={renderMarkdown(seg.text)} />
            )
          }
        </For>
      </div>
    </Show>
  );
}

/**
 * Markdown body: marked + highlight.js output is DOMPurify-sanitized before
 * it reaches the DOM (`renderMarkdown` fails closed to escaped plain text).
 * Complete `smartui` code fences are mounted as interactive `<SmartUI />`
 * components instead of raw JSON code blocks.
 */
export function MarkdownBody(props: MarkdownBodyProps) {
  return (
    <Show
      when={props.streaming === true}
      fallback={<StaticMarkdownBody text={props.text} class={props.class} />}
    >
      <StreamingMarkdownBody text={props.text} class={props.class} />
    </Show>
  );
}
