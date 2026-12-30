import { For, Show } from "solid-js";
import { IconClose, IconFileText, IconPaperclip } from "../../components/Icons";
import { createAttachmentStore, formatFileSize } from "../attachments";
import { DOCUMENT_ACCEPT } from "../textAttachments";
import {
  canUseNativePicker,
  pickAttachmentsNative,
  type AttachmentKind,
} from "../nativeAttachments";

export type AttachmentStore = ReturnType<typeof createAttachmentStore>;

export interface AttachmentBarProps {
  store: AttachmentStore;
}

export function AttachmentButtons(props: AttachmentBarProps) {
  let imageInput: HTMLInputElement | undefined;
  let docInput: HTMLInputElement | undefined;
  const onFiles = (
    input: HTMLInputElement | undefined,
    event: Event & { currentTarget: HTMLInputElement },
  ) => {
    const files = Array.from(event.currentTarget.files ?? []);
    event.currentTarget.value = "";
    if (files.length) void props.store.addFiles(files);
    input?.blur();
  };
  const pickNative = async (kind: AttachmentKind) => {
    try {
      const files = await pickAttachmentsNative(kind);
      if (files.length) await props.store.addFiles(files);
    } catch (error) {
      props.store.showNotice(
        error instanceof Error ? error.message : String(error),
      );
    }
  };
  const onAttachImage = () => {
    if (canUseNativePicker()) void pickNative("image");
    else imageInput?.click();
  };
  const onAttachDocument = () => {
    if (canUseNativePicker()) void pickNative("document");
    else docInput?.click();
  };
  return (
    <div class="attach-btn-group">
      <button
        type="button"
        id="uploadBtn"
        class="attach-btn"
        aria-label="Attach image"
        title="Attach image"
        onClick={onAttachImage}
      >
        <IconPaperclip size={15} />
      </button>
      <input
        ref={imageInput}
        id="imageInput"
        type="file"
        accept="image/*"
        multiple
        hidden
        aria-label="Image files"
        onChange={(event) => onFiles(imageInput, event)}
      />
      <button
        type="button"
        id="docUploadBtn"
        class="attach-btn"
        aria-label="Attach document"
        title="Attach document"
        onClick={onAttachDocument}
      >
        <IconFileText size={15} />
      </button>
      <input
        ref={docInput}
        id="docInput"
        type="file"
        accept={DOCUMENT_ACCEPT}
        multiple
        hidden
        aria-label="Document files"
        onChange={(event) => onFiles(docInput, event)}
      />
    </div>
  );
}

export function AttachmentBar(props: AttachmentBarProps) {
  const pendingDocs = () => [
    ...props.store.documents().map((doc, index) => ({
      file: doc.file,
      mediaType: doc.mediaType,
      remove: () => props.store.removeDocument(index),
    })),
    ...props.store.texts().map((text, index) => ({
      file: text.file,
      mediaType: text.mediaType,
      remove: () => props.store.removeText(index),
    })),
  ];
  return (
    <Show
      when={
        props.store.images().length > 0 ||
        pendingDocs().length > 0 ||
        props.store.notice()
      }
    >
      <div class="attachments-bar">
        <Show when={props.store.images().length > 0}>
          <div
            id="imagePreview"
            class="preview-strip"
            aria-label="Pending images"
          >
            <For each={props.store.images()}>
              {(image, index) => (
                <div class="preview-thumb-wrap">
                  <img
                    class="preview-thumb"
                    src={image.dataUrl}
                    alt={image.file.name || "image"}
                    title={image.file.name || "image"}
                  />
                  <button
                    type="button"
                    class="preview-thumb-del"
                    aria-label={"Remove " + (image.file.name || "image")}
                    title="Remove attachment"
                    onClick={() => props.store.removeImage(index())}
                  >
                    <IconClose size={12} />
                  </button>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={pendingDocs().length > 0}>
          <div
            id="docPreview"
            class="preview-strip"
            aria-label="Pending documents"
          >
            <For each={pendingDocs()}>
              {(doc) => (
                <div class="preview-doc-wrap">
                  <span class="preview-doc-icon" aria-hidden="true">
                    <IconFileText
                      size={14}
                      class={
                        doc.mediaType === "application/pdf"
                          ? "doc-icon-pdf"
                          : "doc-icon-text"
                      }
                    />
                  </span>
                  <span class="preview-doc-info">
                    {doc.file.name + " (" + formatFileSize(doc.file.size) + ")"}
                  </span>
                  <button
                    type="button"
                    class="preview-thumb-del"
                    aria-label={"Remove " + doc.file.name}
                    title="Remove attachment"
                    onClick={doc.remove}
                  >
                    <IconClose size={12} />
                  </button>
                </div>
              )}
            </For>
          </div>
        </Show>
        <Show when={props.store.notice()}>
          <div class="attachment-notice" role="alert">
            <span>{props.store.notice()}</span>{" "}
            <button
              type="button"
              class="attachment-notice-dismiss"
              aria-label="Dismiss attachment notice"
              onClick={() => props.store.dismissNotice()}
            >
              <IconClose size={12} />
            </button>
          </div>
        </Show>
      </div>
    </Show>
  );
}
