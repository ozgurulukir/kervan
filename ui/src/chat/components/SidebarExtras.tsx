import { For, Show, createSignal } from "solid-js";
import {
  IconClear,
  IconCompact,
  IconDownload,
  IconHistory,
  IconSearch,
} from "../../components/Icons";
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
  themeOnly?: boolean;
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

  if (props.themeOnly) {
    return (
      <div class="theme-row">
        <label class="theme-row-label" for="theme-picker">
          Theme
        </label>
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
    );
  }

  return (
    <>
      <Show when={props.onSubmitPrompt}>
        <div class="sidebar-section">
          <div class="sidebar-search-wrap">
            <IconSearch size={14} class="sidebar-search-icon" />
            <input
              id="search-input"
              type="text"
              placeholder="Search session…"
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
        </div>
      </Show>

      <Show when={props.projects !== undefined}>
        <div class="sidebar-section">
          <div class="section-title">Workspaces</div>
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
          <div class="section-title">Session</div>
          <div class="sidebar-actions-grid">
            <button
              id="btn-compact"
              type="button"
              class="sidebar-btn"
              onClick={() => props.onSubmitPrompt?.("/compact")}
            >
              <IconCompact size={14} />
              <span>Compact</span>
            </button>
            <button
              id="btn-history"
              type="button"
              class="sidebar-btn"
              onClick={() => props.onSubmitPrompt?.("/history")}
            >
              <IconHistory size={14} />
              <span>History</span>
            </button>
            <button
              id="btn-clear"
              type="button"
              class="sidebar-btn"
              onClick={() => props.onSubmitPrompt?.("/clear")}
            >
              <IconClear size={14} />
              <span>Clear</span>
            </button>
            <button
              id="btn-download-md"
              type="button"
              class="sidebar-btn"
              onClick={() => downloadTranscriptMarkdown(props.activeTab)}
            >
              <IconDownload size={14} />
              <span>Export .md</span>
            </button>
          </div>
        </div>
      </Show>
    </>
  );
}
