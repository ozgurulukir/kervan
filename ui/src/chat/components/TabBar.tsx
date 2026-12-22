import { For } from "solid-js";
import type { ChatTab } from "../types";

export interface TabBarProps {
  tabs: ChatTab[];
  activeCwd: string;
  onActivate: (cwd: string) => void;
  onClose: (cwd: string) => void;
}

export function TabBar(props: TabBarProps) {
  // Plain navigation, not ARIA tabs: the tab pattern demands owned
  // tabpanels and arrow-key roving, and a per-tab close button cannot
  // be owned by a tablist (axe `aria-required-children`, #1239 a11y
  // gate). `aria-current` carries the active state honestly.
  return (
    <nav id="tab-bar" class="tab-bar" aria-label="Sessions">
      <For each={props.tabs}>
        {(tab) => (
          <div class="tab" classList={{ active: tab.cwd === props.activeCwd }}>
            <button
              type="button"
              class="tab-name"
              aria-current={tab.cwd === props.activeCwd ? "true" : undefined}
              onClick={() => props.onActivate(tab.cwd)}
            >
              {tab.label || tab.cwd.split("/").pop() || tab.cwd}
            </button>
            <button
              type="button"
              class="tab-close"
              aria-label={"Close tab " + tab.label}
              title="Close"
              onClick={(event) => {
                event.stopPropagation();
                props.onClose(tab.cwd);
              }}
            >
              {"\u2715"}
            </button>
          </div>
        )}
      </For>
    </nav>
  );
}
