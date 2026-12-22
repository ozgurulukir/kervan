import {
  Show,
  createEffect,
  createMemo,
  createSignal,
  onCleanup,
  onMount,
} from "solid-js";
import { ChatShell } from "./chat/components/ChatShell";
import { createRuntimeConnection } from "./chat/tauriConnection";
import { createChatController } from "./chat/controller";
import { DiffPanel } from "./panels/DiffPanel";
import { GraphPanel } from "./panels/GraphPanel";
import { MailboxPanel } from "./panels/MailboxPanel";
import {
  PanelHost,
  type PanelDiff,
  type SplitPanelId,
} from "./panels/PanelHost";
import { sendRpc } from "./panels/panelTransport";
import type { ProjectEntry } from "./panels/projects";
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

export default function App(props: { transport?: Transport }) {
  const [theme, setTheme] = createSignal(loadTheme());
  const [daemonState, setDaemonState] = createSignal<TransportState>("idle");
  const [diff, setDiff] = createSignal<PanelDiff | null>(null);
  const [activeSplit, setActiveSplit] = createSignal<SplitPanelId | null>(null);
  const [projects, setProjects] = createSignal<readonly ProjectEntry[]>([]);
  applyTheme(theme(), defaultThemeTarget());

  // The controller lives in App (#1239) so the panel host can bridge
  // project opens and slash commands into the active tab; ChatShell
  // boots it because App passes `boot`.
  const controller = createChatController({
    createConnection: (cwd) => createRuntimeConnection(cwd),
    storage: typeof localStorage !== "undefined" ? localStorage : null,
  });
  const activeTab = createMemo(
    () => controller.state.tabs[controller.state.activeCwd],
  );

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
        {props.transport ? (
          <PanelHost
            transport={props.transport}
            activeCwd={controller.state.activeCwd || null}
            activeSessionId={activeTab()?.sessionId ?? null}
            currentModel={activeTab()?.model || undefined}
            themeKey={theme()}
            diff={diff()}
            activeSplit={activeSplit()}
            onToggleSplit={toggleSplit}
            onProjectsChange={setProjects}
            onOpenProject={(cwd) => controller.openProject(cwd)}
            onSubmitPrompt={(command) => controller.submitPrompt(command)}
          />
        ) : null}
        <ChatShell
          controller={controller}
          boot
          projects={props.transport ? projects() : undefined}
          theme={theme()}
          onSelectTheme={chooseTheme}
          onShowDiff={(title, text) => {
            setDiff({ title, diff: text });
            setActiveSplit("diff");
          }}
        />
        <Show when={props.transport}>
          {(transport) => (
            <Show when={activeSplit()}>
              {(splitId) => (
                <aside
                  class="right-split-panel"
                  aria-label={
                    splitId() === "graph"
                      ? "Graph and DAG"
                      : splitId() === "mailbox"
                        ? "Mailbox"
                        : "Diff Preview"
                  }
                >
                  <Show when={splitId() === "graph"}>
                    <GraphPanel
                      transport={transport()}
                      themeKey={theme()}
                      onClose={() => setActiveSplit(null)}
                    />
                  </Show>
                  <Show when={splitId() === "mailbox"}>
                    <MailboxPanel transport={transport()} />
                  </Show>
                  <Show when={splitId() === "diff"}>
                    <DiffPanel
                      title={diff()?.title}
                      diffText={diff()?.diff ?? ""}
                      onClose={() => setActiveSplit(null)}
                    />
                  </Show>
                </aside>
              )}
            </Show>
          )}
        </Show>
      </div>
    </div>
  );
}
