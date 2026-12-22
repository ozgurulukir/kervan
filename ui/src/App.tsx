import {
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import { IconClose } from "./components/Icons";
import { ChatShell } from "./chat/components/ChatShell";
import { createRuntimeConnection } from "./chat/tauriConnection";
import { createChatController } from "./chat/controller";
import { DiffPanel } from "./panels/DiffPanel";
import { GraphPanel } from "./panels/GraphPanel";
import { MailboxPanel } from "./panels/MailboxPanel";
import {
  PanelHost,
  type PanelDiff,
  type PanelId,
  type SplitPanelId,
} from "./panels/PanelHost";
import { sendRpc } from "./panels/panelTransport";
import type { ProjectEntry } from "./panels/projects";
import {
  DatasetStore,
  SmartUIContext,
  type SmartUIContextValue,
} from "./smartui";
import {
  applyTheme,
  defaultThemeTarget,
  loadTheme,
  saveTheme,
} from "./styles/theme";
import type {
  Transport,
  TransportState,
  TransportStateListener,
} from "./transport/types";

type StatefulTransport = Transport & {
  onStateChange?: (listener: TransportStateListener) => () => void;
};

const SPLIT_TITLE: Record<SplitPanelId, string> = {
  graph: "Graph & DAG",
  mailbox: "Mailbox",
  diff: "Diff Preview",
};

export default function App(props: { transport?: Transport }) {
  const [theme, setTheme] = createSignal(loadTheme());
  const [daemonState, setDaemonState] = createSignal<TransportState>("idle");
  const [diff, setDiff] = createSignal<PanelDiff | null>(null);
  const [activeSplit, setActiveSplit] = createSignal<SplitPanelId | null>(null);
  const [openModal, setOpenModal] = createSignal<PanelId | null>(null);
  const [projects, setProjects] = createSignal<readonly ProjectEntry[]>([]);
  applyTheme(theme(), defaultThemeTarget());

  const controller = createChatController({
    createConnection: (cwd) => createRuntimeConnection(cwd),
    storage: typeof localStorage !== "undefined" ? localStorage : null,
  });
  const activeTab = createMemo(
    () => controller.state.tabs[controller.state.activeCwd],
  );
  const smartUiStore = createMemo<DatasetStore | undefined>(() => {
    if (!props.transport) return undefined;
    const store = new DatasetStore(props.transport);
    onCleanup(() => store.dispose());
    return store;
  });
  const smartUiCtx = createMemo<SmartUIContextValue>(() => ({
    transport: props.transport,
    store: smartUiStore(),
    onActionPrompt: (prompt) => controller.submitPrompt(prompt),
  }));

  onMount(() => {
    const transport = props.transport as StatefulTransport | undefined;
    if (!transport) return;
    const initial = (transport as { state?: TransportState }).state;
    if (initial) setDaemonState(initial);
    if (!transport.onStateChange) return;
    const unsubscribe = transport.onStateChange((state) =>
      setDaemonState(state),
    );
    onCleanup(unsubscribe);
  });

  createEffect(() => {
    if (props.transport && daemonState() === "open") {
      sendRpc(props.transport, "projectsList");
    }
  });

  const chooseTheme = (id: string) => {
    setTheme(applyTheme(id, defaultThemeTarget()));
    saveTheme(id);
  };

  const toggleSplit = (id: SplitPanelId) => {
    setActiveSplit((cur) => (cur === id ? null : id));
  };

  return (
    <div class="app-root">
      <div class="app-main">
        <Show when={props.transport}>
          {(transport) => (
            <PanelHost
              transport={transport()}
              activeCwd={controller.state.activeCwd || null}
              activeSessionId={activeTab()?.sessionId ?? null}
              currentModel={activeTab()?.model || undefined}
              themeKey={theme()}
              diff={diff()}
              openPanel={openModal()}
              onOpenPanelChange={setOpenModal}
              activeSplit={activeSplit()}
              onToggleSplit={toggleSplit}
              onProjectsChange={setProjects}
              onOpenProject={(cwd) => controller.openProject(cwd)}
              onSubmitPrompt={(command) => controller.submitPrompt(command)}
            />
          )}
        </Show>
        <SmartUIContext.Provider value={smartUiCtx()}>
          <ChatShell
            controller={controller}
            boot
            projects={props.transport ? projects() : undefined}
            theme={theme()}
            activeSplit={activeSplit()}
            onSelectTheme={chooseTheme}
            onToggleSplit={props.transport ? toggleSplit : undefined}
            onOpenModelPicker={
              props.transport ? () => setOpenModal("model") : undefined
            }
            onShowDiff={(title, text) => {
              setDiff({ title, diff: text });
              setActiveSplit("diff");
            }}
          />
        </SmartUIContext.Provider>
        <Show when={props.transport}>
          {(transport) => (
            <Show when={activeSplit()}>
              {(splitId) => (
                <aside
                  class="right-split-panel"
                  aria-label={SPLIT_TITLE[splitId()]}
                >
                  <div class="right-split-header">
                    <span class="right-split-title">
                      {SPLIT_TITLE[splitId()]}
                    </span>
                    <button
                      type="button"
                      class="topbar-icon-btn"
                      aria-label={"Close " + SPLIT_TITLE[splitId()]}
                      title="Close panel"
                      onClick={() => setActiveSplit(null)}
                    >
                      <IconClose size={15} />
                    </button>
                  </div>
                  <div class="right-split-body">
                    <Show when={splitId() === "graph"}>
                      <GraphPanel transport={transport()} themeKey={theme()} />
                    </Show>
                    <Show when={splitId() === "mailbox"}>
                      <MailboxPanel transport={transport()} />
                    </Show>
                    <Show when={splitId() === "diff"}>
                      <DiffPanel
                        title={diff()?.title}
                        diffText={diff()?.diff ?? ""}
                      />
                    </Show>
                  </div>
                </aside>
              )}
            </Show>
          )}
        </Show>
      </div>
    </div>
  );
}
