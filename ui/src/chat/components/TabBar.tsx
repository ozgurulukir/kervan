import { For, createSelector } from "solid-js";
import { IconClose } from "../../components/Icons";
import type { ChatTab } from "../types";

export interface TabBarProps {
  tabs: ChatTab[];
  activeCwd: string;
  onActivate: (cwd: string) => void;
  onClose: (cwd: string) => void;
}

function tabLabel(tab: ChatTab): string {
  const raw = (tab.label || tab.cwd.split("/").pop() || tab.cwd).replace(
    /^\u{1F3E0}\s*/u,
    "",
  );
  return raw || "Home";
}

function tabInitial(label: string): string {
  const ch = label.trim().charAt(0);
  return ch ? ch.toUpperCase() : "K";
}

export function TabBar(props: TabBarProps) {
  const isSelected = createSelector(() => props.activeCwd);
  return (
    <nav id="tab-bar" class="tab-bar" aria-label="Sessions">
      <For each={props.tabs}>
        {(tab) => {
          const label = () => tabLabel(tab);
          return (
            <div class="tab" classList={{ active: isSelected(tab.cwd) }}>
              <span class="tab-badge" aria-hidden="true">
                {tabInitial(label())}
              </span>
              <button
                type="button"
                class="tab-name"
                aria-current={isSelected(tab.cwd) ? "true" : undefined}
                onClick={() => props.onActivate(tab.cwd)}
              >
                {label()}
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
                <IconClose size={12} />
              </button>
            </div>
          );
        }}
      </For>
    </nav>
  );
}
