import { onCleanup, onMount } from "solid-js";
import { IconClose } from "../../components/Icons";

export interface ImageModalProps {
  src: string;
  onClose: () => void;
}

export function ImageModal(props: ImageModalProps) {
  let closeButton: HTMLButtonElement | undefined;
  let previousFocus: HTMLElement | null = null;
  const onKey = (event: KeyboardEvent) => {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    props.onClose();
  };
  onMount(() => {
    previousFocus =
      typeof document !== "undefined"
        ? (document.activeElement as HTMLElement | null)
        : null;
    if (typeof document !== "undefined")
      document.addEventListener("keydown", onKey, true);
    closeButton?.focus();
    onCleanup(() => {
      if (typeof document !== "undefined")
        document.removeEventListener("keydown", onKey, true);
      if (previousFocus && typeof previousFocus.focus === "function")
        previousFocus.focus();
    });
  });
  return (
    <div
      class="image-modal"
      role="dialog"
      aria-modal="true"
      aria-label="Image preview"
      onClick={(event) => {
        if (event.target === event.currentTarget) props.onClose();
      }}
    >
      <img src={props.src} alt="Attached preview" />
      <button
        ref={closeButton}
        type="button"
        class="image-modal-close"
        aria-label="Close image"
        onClick={() => props.onClose()}
      >
        <IconClose size={16} />
      </button>
    </div>
  );
}

export function DiffPreviewPanel(props: {
  title: string;
  diff: string;
  onClose: () => void;
}) {
  return (
    <div
      id="diff-panel"
      class="diff-panel"
      role="dialog"
      aria-label="Diff preview"
    >
      <div class="diff-header">
        <span id="diff-title">{props.title}</span>
        <button
          id="btn-close-diff"
          type="button"
          aria-label="Close diff preview"
          onClick={() => props.onClose()}
        >
          <IconClose size={14} />
        </button>
      </div>
      <pre id="diff-content" class="diff-content">
        {props.diff}
      </pre>
    </div>
  );
}
