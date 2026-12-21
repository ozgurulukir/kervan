import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import {
  THEMES,
  THEME_STORAGE_KEY,
  applyTheme,
  isLightTheme,
  loadTheme,
  mermaidThemeFor,
  saveTheme,
  type StorageLike,
  type ThemeTarget,
} from "./theme";

const here = path.dirname(fileURLToPath(import.meta.url));
const styleSource = fs.readFileSync(
  path.resolve(here, "../../../gateways/web/public/style.css"),
  "utf8",
);

const tokenFiles = [
  "base.css",
  "themes/catppuccin.css",
  "themes/tokyo-night.css",
  "themes/classics.css",
  "themes/auto-light.css",
];
const tokenCss = tokenFiles
  .map((file) => fs.readFileSync(path.join(here, file), "utf8"))
  .join("\n");

type Block = { name: string; body: string };

function parseThemeBlocks(css: string): Block[] {
  const lines = css.split(/\r?\n/);
  const openRe = /^\s*(\[data-theme="([^"]+)"\]|:root[^\{]*?)\s*\{/;
  const blocks: Block[] = [];
  let current: { name: string; start: number; depth: number } | null = null;
  for (const [index, line] of lines.entries()) {
    if (current) {
      for (const ch of line) {
        if (ch === "{") current.depth += 1;
        else if (ch === "}") {
          current.depth -= 1;
          if (current.depth === 0) {
            blocks.push({
              name: current.name,
              body: lines.slice(current.start + 1, index).join("\n"),
            });
            current = null;
            break;
          }
        }
      }
      continue;
    }
    const match = line.match(openRe);
    if (match) {
      current = { name: (match[2] ?? match[1]).trim(), start: index, depth: 1 };
    }
  }
  expect(current).toBeNull();
  return blocks;
}

function declarations(body: string): Map<string, string> {
  const found = new Map<string, string>();
  for (const match of body.matchAll(/(--[a-z-]+)\s*:\s*([^;]+);/g)) {
    found.set(match[1]!, match[2]!.trim());
  }
  return found;
}

function byName(blocks: Block[]): Map<string, Map<string, string>> {
  return new Map(blocks.map((block) => [block.name, declarations(block.body)]));
}

describe("CSS theme tokens", () => {
  it("migrates all 13 theme blocks with identical token declarations", () => {
    const migrated = parseThemeBlocks(tokenCss);
    const source = parseThemeBlocks(styleSource);
    expect(migrated).toHaveLength(13);
    expect(source).toHaveLength(13);
    const migratedMap = byName(migrated);
    const sourceMap = byName(source);
    expect([...migratedMap.keys()]).toEqual([...sourceMap.keys()]);
    for (const [name, tokens] of sourceMap) {
      expect(migratedMap.get(name), name).toEqual(tokens);
    }
  });

  it("defines every referenced token in every theme block", () => {
    const blocks = parseThemeBlocks(tokenCss);
    const refs = new Set<string>();
    for (const match of tokenCss.matchAll(/var\((--[a-z-]+)/g)) {
      refs.add(match[1]!);
    }
    expect(refs.size).toBeGreaterThan(0);
    for (const block of blocks) {
      const defined = declarations(block.body);
      for (const ref of refs) {
        expect(defined.has(ref), `${block.name}: ${ref}`).toBe(true);
      }
      expect(defined.get("--mermaid-bg")).toBe("var(--bg-secondary)");
      for (const token of [
        "--warning",
        "--accent-overlay",
        "--overlay-strong",
        "--overlay-stronger",
        "--shadow-lift",
      ]) {
        expect(defined.has(token), `${block.name}: ${token}`).toBe(true);
      }
    }
  });
});

function fakeTarget(prefersLight = false) {
  const dataset: Record<string, string | undefined> = {};
  const links: Record<string, { disabled: boolean }> = {
    "hljs-light": { disabled: false },
    "hljs-dark": { disabled: false },
  };
  const target: ThemeTarget = {
    documentElement: { dataset },
    getElementById: (id) => links[id] ?? null,
    matchMedia: () => ({ matches: prefersLight }),
  };
  return { target, dataset, links };
}

function memoryStorage(initial?: Record<string, string>) {
  const data = new Map(Object.entries(initial ?? {}));
  const storage: StorageLike = {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => {
      data.set(key, value);
    },
  };
  return { storage, data };
}

describe("theme switcher", () => {
  it("exposes the migrated theme catalog with unique ids", () => {
    expect(THEMES).toHaveLength(13);
    expect(new Set(THEMES.map((theme) => theme.id)).size).toBe(13);
    expect(THEMES[0]?.id).toBe("auto");
    expect(isLightTheme("catppuccin-latte")).toBe(true);
    expect(isLightTheme("tokyo-night-day")).toBe(true);
    expect(isLightTheme("gruvbox-light")).toBe(true);
    expect(isLightTheme("dracula")).toBe(false);
  });

  it("loads and saves the theme with a safe fallback", () => {
    const { storage, data } = memoryStorage();
    expect(loadTheme(storage)).toBe("auto");
    saveTheme("nord", storage);
    expect(data.get(THEME_STORAGE_KEY)).toBe("nord");
    expect(loadTheme(storage)).toBe("nord");
    const unknown = memoryStorage({ [THEME_STORAGE_KEY]: "not-a-theme" });
    expect(loadTheme(unknown.storage)).toBe("auto");
    const broken: StorageLike = {
      getItem: () => {
        throw new Error("denied");
      },
      setItem: () => {
        throw new Error("denied");
      },
    };
    expect(loadTheme(broken)).toBe("auto");
    expect(() => saveTheme("nord", broken)).not.toThrow();
  });

  it("applies data-theme and toggles the highlight stylesheets", () => {
    const dark = fakeTarget();
    expect(applyTheme("nord", dark.target)).toBe("nord");
    expect(dark.dataset.theme).toBe("nord");
    expect(dark.links["hljs-light"]?.disabled).toBe(true);
    expect(dark.links["hljs-dark"]?.disabled).toBe(false);

    const light = fakeTarget();
    expect(applyTheme("gruvbox-light", light.target)).toBe("gruvbox-light");
    expect(light.links["hljs-light"]?.disabled).toBe(false);
    expect(light.links["hljs-dark"]?.disabled).toBe(true);
  });

  it("auto follows prefers-color-scheme and unknown ids normalize to auto", () => {
    const autoLight = fakeTarget(true);
    autoLight.dataset.theme = "nord";
    expect(applyTheme("auto", autoLight.target)).toBe("auto");
    expect(autoLight.dataset.theme).toBeUndefined();
    expect(autoLight.links["hljs-light"]?.disabled).toBe(false);
    expect(autoLight.links["hljs-dark"]?.disabled).toBe(true);

    const unknown = fakeTarget(false);
    expect(applyTheme("bogus", unknown.target)).toBe("auto");
    expect(unknown.dataset.theme).toBeUndefined();
    expect(unknown.links["hljs-light"]?.disabled).toBe(true);
    expect(unknown.links["hljs-dark"]?.disabled).toBe(false);
  });

  it("selects a mermaid theme from id and OS preference", () => {
    expect(mermaidThemeFor("auto", true)).toBe("default");
    expect(mermaidThemeFor("auto", false)).toBe("dark");
    expect(mermaidThemeFor("tokyo-night-day", false)).toBe("default");
    expect(mermaidThemeFor("dracula", true)).toBe("dark");
  });
});
