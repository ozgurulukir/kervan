/**
 * Diff preview panel (#1239, successor of `diffPanel.js` #1160).
 *
 * Each file section is a collapsible `<details>` headed by its
 * filename and `+N −M · K hunks` meta; the first real file section
 * starts open. Copy yields the raw unified diff text. All diff
 * lines render as text nodes — no HTML parsing of model output.
 */
import { For, Show, createMemo, createSignal, onCleanup } from "solid-js";
import { IconCheck, IconDiff } from "../components/Icons";
import {
  diffFileSections,
  diffOpenIndex,
  diffSectionMeta,
  type DiffLineKind,
} from "./diff";
import { copyText } from "./panelActions";

function lineClass(kind: DiffLineKind): string {
  return kind === "context" ? "diff-line" : "diff-line diff-line-" + kind;
}

export function DiffPanel(props: {
  title?: string;
  diffText: string;
  onClose?: () => void;
}) {
  const [copied, setCopied] = createSignal(false);
  let copyTimer: unknown = null;
  onCleanup(() => {
    if (copyTimer != null)
      clearTimeout(copyTimer as ReturnType<typeof setTimeout>);
  });

  const sections = createMemo(() => diffFileSections(props.diffText));
  const openIdx = createMemo(() => diffOpenIndex(sections()));

  const copyDiff = (): void => {
    copyText(
      props.diffText,
      () => {
        setCopied(true);
        copyTimer = setTimeout(() => setCopied(false), 1500);
      },
      () => setCopied(false),
    );
  };

  return (
    <div class="diff-panel">
      <div class="diff-head">
        <span class="diff-title">
          <Show
            when={props.title}
            fallback={
              <>
                <IconDiff size={14} class="kv-inline-icon" /> Diff Preview
              </>
            }
          >
            {props.title}
          </Show>
        </span>
        <button type="button" class="btn-secondary" onClick={copyDiff}>
          <Show when={copied()} fallback="Copy diff">
            <IconCheck size={13} class="kv-inline-icon" /> Copied!
          </Show>
        </button>
        <Show when={props.onClose}>
          <button
            type="button"
            class="btn-secondary"
            onClick={() => props.onClose?.()}
          >
            Close
          </button>
        </Show>
      </div>
      <div class="diff-content">
        <For each={sections()}>
          {(sec, idx) => (
            <details class="diff-file" open={idx() === openIdx()}>
              <summary class="diff-file-head">
                <span class="diff-file-name">{sec.path}</span>
                <span class="diff-file-meta">{diffSectionMeta(sec)}</span>
              </summary>
              <For each={sec.lines}>
                {(line, i) => (
                  <div class={lineClass(sec.kinds[i()] ?? "meta")}>
                    {line || " "}
                  </div>
                )}
              </For>
            </details>
          )}
        </For>
      </div>
    </div>
  );
}
