import { For, createSignal } from "solid-js";
import {
  THEMES,
  applyTheme,
  defaultThemeTarget,
  loadTheme,
  saveTheme,
} from "./styles/theme";

export default function App() {
  const [theme, setTheme] = createSignal(loadTheme());
  applyTheme(theme(), defaultThemeTarget());

  const chooseTheme = (id: string) => {
    setTheme(applyTheme(id, defaultThemeTarget()));
    saveTheme(id);
  };

  return (
    <main>
      <h1>Kervan</h1>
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
    </main>
  );
}
