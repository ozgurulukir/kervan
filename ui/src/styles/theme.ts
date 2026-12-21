/** Theme switcher migrated from `gateways/web/public/themes.js` (#1236). */
export const THEME_STORAGE_KEY = "kervan-theme";

export interface ThemeDefinition {
  id: string;
  label: string;
  group: string;
  mermaid: "dark" | "default" | null;
}

export const THEMES: readonly ThemeDefinition[] = [
  { id: "auto", label: "Auto (system)", group: "General", mermaid: null },
  { id: "", label: "Kervan Classic", group: "General", mermaid: "dark" },
  {
    id: "catppuccin-latte",
    label: "Catppuccin Latte",
    group: "Catppuccin",
    mermaid: "default",
  },
  {
    id: "catppuccin-frappe",
    label: "Catppuccin Frappé",
    group: "Catppuccin",
    mermaid: "dark",
  },
  {
    id: "catppuccin-macchiato",
    label: "Catppuccin Macchiato",
    group: "Catppuccin",
    mermaid: "dark",
  },
  {
    id: "catppuccin-mocha",
    label: "Catppuccin Mocha",
    group: "Catppuccin",
    mermaid: "dark",
  },
  {
    id: "tokyo-night",
    label: "Tokyo Night",
    group: "Tokyo Night",
    mermaid: "dark",
  },
  {
    id: "tokyo-night-storm",
    label: "Tokyo Night Storm",
    group: "Tokyo Night",
    mermaid: "dark",
  },
  {
    id: "tokyo-night-day",
    label: "Tokyo Night Day",
    group: "Tokyo Night",
    mermaid: "default",
  },
  { id: "dracula", label: "Dracula", group: "Popular", mermaid: "dark" },
  { id: "nord", label: "Nord", group: "Popular", mermaid: "dark" },
  {
    id: "gruvbox-dark",
    label: "Gruvbox Dark",
    group: "Gruvbox",
    mermaid: "dark",
  },
  {
    id: "gruvbox-light",
    label: "Gruvbox Light",
    group: "Gruvbox",
    mermaid: "default",
  },
];

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
}

export interface ThemeDocumentLike {
  documentElement: { dataset: Record<string, string | undefined> };
  getElementById(id: string): { disabled: boolean } | null;
}

export interface ThemeTarget extends ThemeDocumentLike {
  matchMedia?(query: string): { matches: boolean };
}

export function isKnownTheme(id: unknown): id is string {
  return typeof id === "string" && THEMES.some((theme) => theme.id === id);
}

export function normalizeThemeId(id: unknown): string {
  return isKnownTheme(id) ? id : "auto";
}

export function isLightTheme(id: string): boolean {
  return /latte|day|light/.test(id);
}

export function mermaidThemeFor(
  id: string,
  prefersLight: boolean,
): "dark" | "default" {
  if (id === "auto") return prefersLight ? "default" : "dark";
  const theme = THEMES.find((entry) => entry.id === id);
  return theme?.mermaid === "default" ? "default" : "dark";
}

function defaultStorage(): StorageLike | null {
  try {
    return typeof localStorage === "undefined" ? null : localStorage;
  } catch {
    return null;
  }
}

export function defaultThemeTarget(): ThemeTarget {
  if (typeof document === "undefined") {
    throw new Error(
      "Cannot apply theme because document is unavailable. To fix, call applyTheme with an explicit ThemeTarget.",
    );
  }
  return {
    documentElement: document.documentElement,
    getElementById: (id) => {
      const element = document.getElementById(id);
      return element ? (element as unknown as { disabled: boolean }) : null;
    },
    matchMedia:
      typeof window !== "undefined" && typeof window.matchMedia === "function"
        ? (query) => window.matchMedia(query)
        : undefined,
  };
}

export function loadTheme(
  storage: StorageLike | null = defaultStorage(),
): string {
  try {
    const stored = storage?.getItem(THEME_STORAGE_KEY);
    return isKnownTheme(stored) ? stored : "auto";
  } catch {
    return "auto";
  }
}

export function saveTheme(
  id: string,
  storage: StorageLike | null = defaultStorage(),
): void {
  try {
    storage?.setItem(THEME_STORAGE_KEY, normalizeThemeId(id));
  } catch {
    // Private-mode storage is best-effort; the active theme still applies.
  }
}

function applyHljs(
  target: ThemeDocumentLike,
  id: string,
  prefersLight: boolean,
): void {
  const light = target.getElementById("hljs-light");
  const dark = target.getElementById("hljs-dark");
  if (!light || !dark) return;
  if (id === "auto") {
    light.disabled = !prefersLight;
    dark.disabled = prefersLight;
    return;
  }
  const useLight = isLightTheme(id);
  light.disabled = !useLight;
  dark.disabled = useLight;
}

export function applyTheme(
  id: string,
  target: ThemeTarget = defaultThemeTarget(),
): string {
  const normalized = normalizeThemeId(id);
  const prefersLight =
    target.matchMedia?.("(prefers-color-scheme: light)")?.matches ?? false;
  applyHljs(target, normalized, prefersLight);
  if (normalized === "auto") {
    delete target.documentElement.dataset.theme;
  } else {
    target.documentElement.dataset.theme = normalized;
  }
  return normalized;
}
