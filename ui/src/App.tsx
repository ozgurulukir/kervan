import { For, createSignal, onCleanup, onMount } from "solid-js";
import { ChatShell } from "./chat/components/ChatShell";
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
  applyTheme(theme(), defaultThemeTarget());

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
      <ChatShell />
    </div>
  );
}
