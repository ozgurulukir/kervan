import { Show, createSignal, onCleanup, onMount } from "solid-js";
import {
  IconDiff,
  IconGraph,
  IconMailbox,
  IconSidebar,
} from "../../components/Icons";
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
import type { SplitPanelId } from "../../panels/PanelHost";

export interface ChatShellProps {
  controller?: ChatController;
  boot?: boolean;
  projects?: readonly ProjectEntry[];
  theme?: string;
  activeSplit?: SplitPanelId | null;
  onSelectTheme?: (id: string) => void;
  onToggleSplit?: (id: SplitPanelId) => void;
  onOpenModelPicker?: () => void;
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
  const [sidebarOpen, setSidebarOpen] = createSignal(
    typeof window === "undefined" || window.innerWidth > 820,
  );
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
      <aside
        id="sidebar"
        classList={{ "is-collapsed": !sidebarOpen() }}
        aria-label="Kervan sessions"
      >
        <div class="sidebar-header">
          <div class="logo">
            <span>Kervan</span>
          </div>
          <button
            type="button"
            class="topbar-icon-btn"
            aria-label="Collapse sidebar"
            title="Collapse sidebar"
            onClick={() => setSidebarOpen(false)}
          >
            <IconSidebar size={15} />
          </button>
        </div>
        <div class="sidebar-scroll">
          <SidebarExtras
            projects={props.projects}
            activeCwd={controller.state.activeCwd || null}
            activeSessionId={activeTab()?.sessionId ?? null}
            activeTab={activeTab()}
            onOpenProject={(cwd) => {
              controller.openProject(cwd);
              if (typeof window !== "undefined" && window.innerWidth <= 820) {
                setSidebarOpen(false);
              }
            }}
            onSubmitPrompt={(command) => controller.submitPrompt(command)}
          />
        </div>
        <div class="sidebar-footer">
          <Show when={props.theme !== undefined && props.onSelectTheme}>
            <SidebarExtras
              themeOnly
              theme={props.theme}
              onSelectTheme={props.onSelectTheme}
            />
          </Show>
          <StatusBar
            status={controller.state.status}
            retryOffer={controller.state.retryOffer}
            onRetry={() => controller.pressRetry()}
          />
        </div>
      </aside>
      <main id="chat-area">
        <div class="topbar">
          <Show when={!sidebarOpen()}>
            <button
              type="button"
              class="topbar-icon-btn"
              aria-label="Expand sidebar"
              title="Expand sidebar"
              onClick={() => setSidebarOpen(true)}
            >
              <IconSidebar size={15} />
            </button>
          </Show>
          <TabBar
            tabs={tabs()}
            activeCwd={controller.state.activeCwd}
            onActivate={(cwd) => controller.activateTab(cwd)}
            onClose={(cwd) => controller.closeTab(cwd)}
          />
          <Show when={props.onToggleSplit}>
            {(toggle) => (
              <div class="topbar-splits">
                <button
                  type="button"
                  class="topbar-icon-btn"
                  classList={{ active: props.activeSplit === "graph" }}
                  aria-label="Toggle Graph panel"
                  title="Graph & DAG"
                  onClick={() => toggle()("graph")}
                >
                  <IconGraph size={15} />
                </button>
                <button
                  type="button"
                  class="topbar-icon-btn"
                  classList={{ active: props.activeSplit === "mailbox" }}
                  aria-label="Toggle Mailbox panel"
                  title="Mailbox"
                  onClick={() => toggle()("mailbox")}
                >
                  <IconMailbox size={15} />
                </button>
                <button
                  type="button"
                  class="topbar-icon-btn"
                  classList={{ active: props.activeSplit === "diff" }}
                  aria-label="Toggle Diff panel"
                  title="Diff Preview"
                  onClick={() => toggle()("diff")}
                >
                  <IconDiff size={15} />
                </button>
              </div>
            )}
          </Show>
        </div>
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
        <Composer
          controller={controller}
          attachments={attachments}
          onOpenModelPicker={props.onOpenModelPicker}
        />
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
