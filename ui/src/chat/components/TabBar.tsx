import { For } from "solid-js";
import type { ChatTab } from "../types";

export interface TabBarProps {
  tabs: ChatTab[];
  activeCwd: string;
  onActivate: (cwd: string) => void;
  onClose: (cwd: string) => void;
}

export function TabBar(props: TabBarProps) {
  return (
    <div id="tab-bar" class="tab-bar" role="tablist" aria-label="Sessions">
      <For each={props.tabs}>
        {(tab) => (
          <div class="tab" classList={{ active: tab.cwd === props.activeCwd }}>
            <button
              type="button"
              class="tab-name"
              role="tab"
              aria-selected={tab.cwd === props.activeCwd}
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
    </div>
  );
}
