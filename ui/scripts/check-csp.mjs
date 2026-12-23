#!/usr/bin/env node
// Guards that the Vite build output stays inside kervan-web's CSP
// (`script-src 'self'`, no inline scripts, no third-party CDN origins) (#1236).

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const distIndex = path.resolve(here, "../dist/index.html");

if (!fs.existsSync(distIndex)) {
  console.error(
    "Cannot check CSP because dist/index.html is missing. To fix, run `vite build` first.",
  );
  process.exit(1);
}

const html = fs.readFileSync(distIndex, "utf8");
const problems = [];

// ASCII-only lowercasing preserves UTF-16 indices (e.g. `İ` expands under full toLowerCase).
const lower = html.replace(/[A-Z]/g, (c) => c.toLowerCase());
let pos = 0;
while (pos < html.length) {
  const start = lower.indexOf("<script", pos);
  if (start === -1) break;
  const afterOpen = html[start + 7];
  if (afterOpen !== undefined && !/[\s/>]/.test(afterOpen)) {
    pos = start + 7;
    continue;
  }
  const openEnd = html.indexOf(">", start + 7);
  if (openEnd === -1) {
    problems.push("unclosed <script tag in dist/index.html");
    break;
  }
  const attrs = html.slice(start + 7, openEnd);
  let closeSearch = openEnd + 1;
  let closeStart = -1;
  let closeEnd = -1;
  while (closeSearch < html.length) {
    const idx = lower.indexOf("</script", closeSearch);
    if (idx === -1) break;
    const afterClose = html[idx + 8];
    if (afterClose !== undefined && !/[\s/>]/.test(afterClose)) {
      closeSearch = idx + 8;
      continue;
    }
    const end = html.indexOf(">", idx + 8);
    if (end !== -1) {
      closeStart = idx;
      closeEnd = end;
    }
    break;
  }
  if (closeStart === -1) {
    problems.push("unclosed <script> element in dist/index.html");
    break;
  }
  const body = html.slice(openEnd + 1, closeStart);
  if (body.trim().length > 0) {
    problems.push("inline script body found in dist/index.html");
  }
  const src = attrs.match(/\bsrc\s*=\s*["']([^"']+)["']/i)?.[1]?.trim();
  if (!src) {
    problems.push("script tag without src in dist/index.html");
  } else if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(src) || src.startsWith("//")) {
    problems.push(`non-self script origin: ${src}`);
  }
  pos = closeEnd + 1;
}

for (const match of html.matchAll(/\son[a-z]+\s*=/gi)) {
  problems.push(`inline event handler found: ${match[0].trim()}`);
}

if (/javascript:/i.test(html)) {
  problems.push("javascript: URL found in dist/index.html");
}

if (problems.length > 0) {
  console.error("UI CSP check failed:");
  for (const problem of problems) console.error(`  - ${problem}`);
  process.exit(1);
}

console.log(
  "UI CSP check passed: dist/index.html has only self-origin scripts.",
);
