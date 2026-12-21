import { createMemo } from "solid-js";
import { renderMarkdown } from "../markdown";

export interface MarkdownBodyProps {
  text: string;
  streaming?: boolean;
  class?: string;
}

/**
 * Markdown body: marked + highlight.js output is DOMPurify-sanitized before
 * it reaches the DOM (`renderMarkdown` fails closed to escaped plain text).
 */
export function MarkdownBody(props: MarkdownBodyProps) {
  const html = createMemo(() =>
    renderMarkdown(props.text, { plain: props.streaming === true }),
  );
  return <div class={props.class ?? "msg-body"} innerHTML={html()} />;
}
