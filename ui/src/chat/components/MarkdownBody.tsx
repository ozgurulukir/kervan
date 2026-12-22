import { For, Show, createMemo, useContext } from "solid-js";
import { SmartUI, SmartUIContext } from "../../smartui";
import { renderMarkdown } from "../markdown";
import { splitSmartuiSegments } from "../smartuiSegments";

export interface MarkdownBodyProps {
  text: string;
  streaming?: boolean;
  class?: string;
}

/**
 * Markdown body: marked + highlight.js output is DOMPurify-sanitized before
 * it reaches the DOM (`renderMarkdown` fails closed to escaped plain text).
 * Complete `smartui` code fences are mounted as interactive `<SmartUI />`
 * components instead of raw JSON code blocks.
 */
export function MarkdownBody(props: MarkdownBodyProps) {
  const hostCtx = useContext(SmartUIContext);
  const segments = createMemo(() => {
    if (props.streaming === true) {
      return [{ kind: "markdown" as const, text: props.text }];
    }
    return splitSmartuiSegments(props.text);
  });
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
          innerHTML={renderMarkdown(props.text, {
            plain: props.streaming === true,
          })}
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
