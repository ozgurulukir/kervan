import { Show, createEffect, createSignal } from "solid-js";
import { formatFileSize } from "../attachments";
import type { ChatController } from "../controller";
import { slashOptionId, createSlashMenuModel } from "../slashMenu";
import type { SlashCommand } from "../slashCommands";
import {
  AttachmentBar,
  AttachmentButtons,
  type AttachmentStore,
} from "./AttachmentBar";
import { SlashMenu } from "./SlashMenu";

export interface ComposerProps {
  controller: ChatController;
  attachments: AttachmentStore;
}

export function Composer(props: ComposerProps) {
  const model = createSlashMenuModel();
  const [version, setVersion] = createSignal(0);
  const bump = () => setVersion((value) => value + 1);

  const tab = () =>
    props.controller.state.tabs[props.controller.state.activeCwd];
  const draft = () => tab()?.draft ?? "";
  const busy = () => tab()?.isBusy === true;
  const items = () => {
    version();
    return model.items();
  };
  const activeIndex = () => {
    version();
    return model.activeIndex;
  };
  const open = () => {
    version();
    return model.isOpen;
  };
  const activeId = () => {
    const list = items();
    const index = activeIndex();
    const command = list[index >= 0 ? index : 0];
    return command && open() ? slashOptionId(command) : undefined;
  };
  const hasStaged = () =>
    props.attachments.images().length > 0 ||
    props.attachments.documents().length > 0;
  const canSend = () => !busy() && (draft().trim().length > 0 || hasStaged());

  createEffect(() => {
    const value = draft();
    if (value !== model.value) {
      model.onInput(value);
      bump();
    }
  });

  const pick = (command: SlashCommand) => {
    const next = model.accept(command);
    if (next !== null) props.controller.setDraft(next);
    bump();
  };

  const send = () => {
    const current = tab();
    if (!current || current.isBusy) return;
    const images = props.attachments.images();
    const docs = props.attachments.documents();
    const accepted = props.controller.submitPrompt(current.draft ?? "", {
      attachments: props.attachments.buildAttachments(),
      images: images.map((image) => image.dataUrl),
      docs: docs.map(
        (doc) => doc.file.name + " (" + formatFileSize(doc.file.size) + ")",
      ),
    });
    if (!accepted) return;
    props.controller.setDraft("");
    props.attachments.clear();
    model.onInput("");
    model.close();
    bump();
  };

  const onKeyDown = (
    event: KeyboardEvent & { currentTarget: HTMLTextAreaElement },
  ) => {
    if (event.isComposing || event.keyCode === 229) return;
    const result = model.keydown({
      key: event.key,
      isComposing: event.isComposing,
      keyCode: event.keyCode,
    });
    if (result.type === "accept") {
      bump();
      props.controller.setDraft(result.value);
      event.preventDefault();
      event.stopPropagation();
      event.currentTarget.focus();
      return;
    }
    if (
      result.type === "move" ||
      result.type === "close" ||
      result.type === "dismiss"
    ) {
      bump();
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      send();
    }
  };

  const onFocusOut = () => {
    if (model.isOpen) {
      model.close();
      bump();
    }
  };

  return (
    <div id="input-area" class="composer-shell">
      <SlashMenu
        items={items()}
        activeIndex={activeIndex()}
        open={open()}
        onPick={pick}
      />
      <AttachmentBar store={props.attachments} />
      <div id="composer-pill" class="composer-row">
        <AttachmentButtons store={props.attachments} />
        <textarea
          id="input"
          class="composer-input"
          rows={1}
          role="combobox"
          aria-label="Message Kervan"
          aria-autocomplete="list"
          aria-expanded={open()}
          aria-controls="slash-menu"
          aria-activedescendant={activeId()}
          placeholder={
            "Message Kervan\u2026 (Enter to send, Shift+Enter for newline)"
          }
          disabled={busy()}
          value={draft()}
          onInput={(event) => {
            const value = event.currentTarget.value;
            props.controller.setDraft(value);
            model.onInput(value);
            bump();
          }}
          onKeyDown={onKeyDown}
          onFocusOut={onFocusOut}
        />
        <button
          id="btn-send"
          type="button"
          class="composer-btn"
          classList={{ hidden: busy() }}
          aria-label="Send message"
          disabled={!canSend()}
          aria-disabled={!canSend()}
          onClick={send}
        >
          Send
        </button>
        <Show when={busy()}>
          <button
            id="btn-abort"
            type="button"
            class="composer-btn danger"
            aria-label="Abort turn"
            onClick={() => props.controller.abortActive()}
          >
            Abort
          </button>
        </Show>
      </div>
    </div>
  );
}
