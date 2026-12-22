import { Show, createSignal, onCleanup, onMount } from "solid-js";
import { fmtTok } from "../format";
import { createAttachmentStore } from "../attachments";
import { installA11y } from "../a11y";
import type { ChatController } from "../controller";
import { createChatController } from "../controller";
import { createRuntimeConnection } from "../tauriConnection";
import { Composer } from "./Composer";
import { DiffPreviewPanel, ImageModal } from "./Overlays";
import { SidebarExtras } from "./SidebarExtras";
import { StatusBar } from "./StatusBar";
import { TabBar } from "./TabBar";
import { Transcript } from "./Transcript";
import type { ProjectEntry } from "../../panels/projects";

export interface ChatShellProps {
  controller?: ChatController;
  boot?: boolean;
  projects?: readonly ProjectEntry[];
  theme?: string;
  onSelectTheme?: (id: string) => void;
  /** Mirrors tool-card diff previews to the host (#1239 Diff panel). */
  onShowDiff?: (title: string, diff: string) => void;
}

export function ChatShell(props: ChatShellProps) {
  const ownsController = props.controller === undefined;
  const controller =
    props.controller ??
    createChatController({
      createConnection: (cwd) => createRuntimeConnection(cwd),
      storage: typeof localStorage !== "undefined" ? localStorage : null,
    });
  const attachments = createAttachmentStore();
  const [imageSrc, setImageSrc] = createSignal<string | null>(null);
  const [diffPreview, setDiffPreview] = createSignal<{
    title: string;
    diff: string;
  } | null>(null);

  const tabs = () => Object.values(controller.state.tabs);
  const activeTab = () => controller.state.tabs[controller.state.activeCwd];
  const shouldBoot = props.boot ?? ownsController;

  onMount(() => {
    if (shouldBoot) controller.boot();
    const doc = typeof document !== "undefined" ? document : null;
    const removeA11y = doc ? installA11y(doc) : () => {};
    onCleanup(() => removeA11y());
  });

  const focusInput = () => {
    if (typeof document === "undefined") return;
    const input = document.getElementById("input");
    if (input && "focus" in input) (input as HTMLElement).focus();
  };

  return (
    <div class="chat-shell">
      <aside id="sidebar" aria-label="Kervan sessions">
        <div class="logo">{"\u26F5 Kervan"}</div>
        <Show when={activeTab()}>
          {(tab) => (
            <div id="session-info" class="sidebar-section session-info">
              <div>{"Session: " + (tab().sessionId || "?")}</div>
              <div>
                {"CWD: " +
                  (tab().cwd === "__default__" || tab().cwd === "__home__"
                    ? "\u{1F3E0} Home Base (~)"
                    : tab().cwd)}
              </div>
              <div>{"Messages: " + tab().msgCount}</div>
              <div>{"Context: " + fmtTok(tab().contextTokens)}</div>
              <Show when={tab().totalCost > 0}>
                <div>{"Cost: $" + tab().totalCost.toFixed(4)}</div>
              </Show>
            </div>
          )}
        </Show>
        <SidebarExtras
          projects={props.projects}
          activeCwd={controller.state.activeCwd || null}
          activeSessionId={activeTab()?.sessionId ?? null}
          activeTab={activeTab()}
          theme={props.theme}
          onSelectTheme={props.onSelectTheme}
          onOpenProject={(cwd) => controller.openProject(cwd)}
          onSubmitPrompt={(command) => controller.submitPrompt(command)}
        />
        <StatusBar
          status={controller.state.status}
          retryOffer={controller.state.retryOffer}
          onRetry={() => controller.pressRetry()}
        />
      </aside>
      <main id="chat-area">
        <TabBar
          tabs={tabs()}
          activeCwd={controller.state.activeCwd}
          onActivate={(cwd) => controller.activateTab(cwd)}
          onClose={(cwd) => controller.closeTab(cwd)}
        />
        <Show when={controller.state.rpcError}>
          {(message) => (
            <div
              id="rpc-error-banner"
              role="alert"
              onClick={() => controller.clearRpcError()}
            >
              {"Action failed: " + message()}
            </div>
          )}
        </Show>
        <Show when={activeTab()}>
          {(tab) => (
            <Transcript
              controller={controller}
              tab={tab()}
              onSuggestion={(text) => {
                controller.setDraft(text);
                focusInput();
              }}
              onShowImage={(src) => setImageSrc(src)}
              onShowDiff={(title, diff) => {
                setDiffPreview({ title, diff });
                props.onShowDiff?.(title, diff);
              }}
            />
          )}
        </Show>
        <Composer controller={controller} attachments={attachments} />
      </main>
      <Show when={imageSrc()}>
        {(src) => <ImageModal src={src()} onClose={() => setImageSrc(null)} />}
      </Show>
      <Show when={diffPreview()}>
        {(preview) => (
          <DiffPreviewPanel
            title={preview().title}
            diff={preview().diff}
            onClose={() => setDiffPreview(null)}
          />
        )}
      </Show>
    </div>
  );
}
