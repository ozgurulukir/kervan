import { For, createMemo, createSignal, onCleanup, onMount } from "solid-js";
import { ChatShell } from "./chat/components/ChatShell";
import { createRuntimeConnection } from "./chat/tauriConnection";
import { createChatController } from "./chat/controller";
import { PanelHost, type PanelDiff } from "./panels/PanelHost";
import {
  THEMES,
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

  const chooseTheme = (id: string) => {
    setTheme(applyTheme(id, defaultThemeTarget()));
    saveTheme(id);
  };

  return (
    <div class="app-root">
      <header class="app-toolbar">
        {props.transport ? <span>Daemon: {daemonState()}</span> : null}
        <label>
          Theme
          <select
            value={theme()}
            onChange={(event) => chooseTheme(event.currentTarget.value)}
          >
            <For each={THEMES}>
              {(definition) => (
                <option value={definition.id}>{definition.label}</option>
              )}
            </For>
          </select>
        </label>
      </header>
      <div class="app-main">
        {props.transport ? (
          <PanelHost
            transport={props.transport}
            activeCwd={controller.state.activeCwd || null}
            activeSessionId={activeTab()?.sessionId ?? null}
            currentModel={activeTab()?.model || undefined}
            themeKey={theme()}
            diff={diff()}
            onOpenProject={(cwd) => controller.openProject(cwd)}
            onSubmitPrompt={(command) => controller.submitPrompt(command)}
          />
        ) : null}
        <ChatShell
          controller={controller}
          boot
          onShowDiff={(title, text) => setDiff({ title, diff: text })}
        />
      </div>
    </div>
  );
}
