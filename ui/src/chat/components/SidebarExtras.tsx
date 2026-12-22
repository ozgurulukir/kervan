import { For, Show, createSignal } from "solid-js";
import { textOf } from "../../panels/model";
import { ProjectsPanel } from "../../panels/ProjectsPanel";
import type { ProjectEntry } from "../../panels/projects";
import { THEMES } from "../../styles/theme";
import type { ChatTab } from "../types";

export interface SidebarExtrasProps {
  projects?: readonly ProjectEntry[];
  activeCwd?: string | null;
  activeSessionId?: string | null;
  activeTab?: ChatTab;
  theme?: string;
  onSelectTheme?: (id: string) => void;
  onOpenProject?: (cwd: string) => void;
  onSubmitPrompt?: (command: string) => boolean | void;
}

function downloadTranscriptMarkdown(tab: ChatTab | undefined): void {
  if (!tab || typeof document === "undefined") return;
  const lines: string[] = [`# Kervan Session (${tab.label || tab.cwd})`, ""];
  for (const row of tab.rows) {
    if (row.kind === "user") {
      lines.push(`## User`, "", row.text, "");
    } else if (row.kind === "assistant") {
      lines.push(`## Assistant`, "");
      for (const block of row.blocks) {
        if (block.kind === "text") lines.push(block.text, "");
      }
    }
  }
  const blob = new Blob([lines.join("\n")], { type: "text/markdown" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  const safeId = (tab.sessionId || "session").replace(/[^a-zA-Z0-9_-]/g, "_");
  a.download = `kervan-${safeId}.md`;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export function SidebarExtras(props: SidebarExtrasProps) {
  const [search, setSearch] = createSignal("");

  const runSearch = () => {
    const q = search().trim();
    if (!q) return;
    props.onSubmitPrompt?.(`/search ${q}`);
  };

  return (
    <>
      <Show when={props.projects !== undefined}>
        <div class="sidebar-section sidebar-projects">
          <div class="section-title">Projects</div>
          <ProjectsPanel
            projects={props.projects ?? []}
            activeTab={props.activeCwd}
            activeTabSessionId={props.activeSessionId}
            onOpenHome={() => props.onOpenProject?.("__home__")}
            onOpenProject={(p) => {
              const cwd = textOf(p.cwd);
              if (cwd) props.onOpenProject?.(cwd);
            }}
            onSubmitPrompt={props.onSubmitPrompt}
          />
        </div>
      </Show>

      <Show when={props.onSubmitPrompt}>
        <div class="sidebar-section">
          <input
            id="search-input"
            type="text"
            placeholder={"\u{1F50D} Search\u2026"}
            aria-label="Search conversation"
            value={search()}
            onInput={(e) => setSearch(e.currentTarget.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                runSearch();
              }
            }}
          />
        </div>

        <div class="sidebar-section">
          <button
            id="btn-compact"
            type="button"
            class="sidebar-btn"
            onClick={() => props.onSubmitPrompt?.("/compact")}
          >
            {"\u{1F5DC}\uFE0F Compact"}
          </button>
          <button
            id="btn-history"
            type="button"
            class="sidebar-btn"
            onClick={() => props.onSubmitPrompt?.("/history")}
          >
            {"\u{1F4DC} History"}
          </button>
          <button
            id="btn-clear"
            type="button"
            class="sidebar-btn"
            onClick={() => props.onSubmitPrompt?.("/clear")}
          >
            {"\u{1F9F9} Clear"}
          </button>
          <div class="btn-group">
            <button
              id="btn-download-md"
              type="button"
              class="sidebar-btn"
              onClick={() => downloadTranscriptMarkdown(props.activeTab)}
            >
              {"\u{1F4BE} .md"}
            </button>
          </div>
        </div>
      </Show>

      <Show when={props.theme !== undefined && props.onSelectTheme}>
        <div class="sidebar-section">
          <div class="section-title">Theme</div>
          <select
            id="theme-picker"
            title="Color theme"
            aria-label="Color theme"
            value={props.theme}
            onChange={(e) => props.onSelectTheme?.(e.currentTarget.value)}
          >
            <For each={THEMES}>
              {(definition) => (
                <option value={definition.id}>{definition.label}</option>
              )}
            </For>
          </select>
        </div>
      </Show>
    </>
  );
}
