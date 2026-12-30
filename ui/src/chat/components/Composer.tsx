import { Show, createEffect, createSignal } from "solid-js";
import {
  IconArrowUp,
  IconChevronDown,
  IconModel,
  IconStop,
} from "../../components/Icons";
import { formatFileSize } from "../attachments";
import type { ChatController } from "../controller";
import { fmtTok } from "../format";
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
  onOpenModelPicker?: () => void;
}

function displayCwd(cwd: string): string {
  if (!cwd || cwd === "__default__" || cwd === "__home__")
    return "Home Base (~)";
  return cwd;
}

export function Composer(props: ComposerProps) {
  let textareaRef: HTMLTextAreaElement | undefined;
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
    props.attachments.documents().length > 0 ||
    props.attachments.texts().length > 0;
  const canSend = () => !busy() && (draft().trim().length > 0 || hasStaged());

  const resizeTextarea = () => {
    if (!textareaRef) return;
    textareaRef.style.height = "auto";
    textareaRef.style.height = Math.min(textareaRef.scrollHeight, 150) + "px";
  };

  createEffect(() => {
    const value = draft();
    if (value !== model.value) {
      model.onInput(value);
      bump();
    }
    resizeTextarea();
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
    const docs = [
      ...props.attachments.documents(),
      ...props.attachments.texts(),
    ];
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
        <textarea
          ref={textareaRef}
          id="input"
          class="composer-input"
          rows={1}
          role="combobox"
          aria-label="Message Kervan"
          aria-autocomplete="list"
          aria-expanded={open()}
          aria-controls="slash-menu"
          aria-activedescendant={activeId()}
          placeholder="Ask Kervan anything… (/ for commands, Shift+Enter for newline)"
          disabled={busy()}
          value={draft()}
          onInput={(event) => {
            const value = event.currentTarget.value;
            props.controller.setDraft(value);
            model.onInput(value);
            bump();
            resizeTextarea();
          }}
          onKeyDown={onKeyDown}
          onFocusOut={onFocusOut}
        />
        <div class="composer-toolbar">
          <div class="composer-toolbar-left">
            <AttachmentButtons store={props.attachments} />
            <Show when={props.onOpenModelPicker}>
              {(openPicker) => (
                <button
                  type="button"
                  class="composer-model-chip"
                  title="Switch model"
                  aria-label="Switch model"
                  onClick={() => openPicker()()}
                >
                  <IconModel size={13} />
                  <span>{tab()?.model || "Model"}</span>
                  <IconChevronDown size={12} />
                </button>
              )}
            </Show>
          </div>
          <div class="composer-toolbar-right">
            <button
              id="btn-send"
              type="button"
              class="composer-btn"
              classList={{ hidden: busy() }}
              aria-label="Send message"
              title="Send message"
              disabled={!canSend()}
              aria-disabled={!canSend()}
              onClick={send}
            >
              <IconArrowUp size={16} />
            </button>
            <Show when={busy()}>
              <button
                id="btn-abort"
                type="button"
                class="composer-btn danger"
                aria-label="Abort turn"
                title="Stop generating"
                onClick={() => props.controller.abortActive()}
              >
                <IconStop size={14} />
              </button>
            </Show>
          </div>
        </div>
      </div>
      <Show when={tab()}>
        {(current) => (
          <div id="session-info" class="context-strip">
            <span class="context-strip-group">
              <span class="context-cwd" title={current().cwd}>
                {displayCwd(current().cwd)}
              </span>
            </span>
            <span class="context-strip-group tabular">
              <span>{current().msgCount + " msgs"}</span>
              <span>{fmtTok(current().contextTokens) + " ctx"}</span>
              <Show when={current().totalCost > 0}>
                <span>{"$" + current().totalCost.toFixed(4)}</span>
              </Show>
            </span>
          </div>
        )}
      </Show>
    </div>
  );
}
