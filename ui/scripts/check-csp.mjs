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

for (const match of html.matchAll(/<script\b([^>]*)>([\s\S]*?)<\/script>/gi)) {
  const [, attrs, body] = match;
  if (body.trim().length > 0) {
    problems.push("inline script body found in dist/index.html");
  }
  const src = attrs.match(/\bsrc\s*=\s*["']([^"']+)["']/i)?.[1];
  if (!src) {
    problems.push("script tag without src in dist/index.html");
    continue;
  }
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(src) || src.startsWith("//")) {
    problems.push(`non-self script origin: ${src}`);
  }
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
