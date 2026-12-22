import { defineConfig } from "@playwright/test";

/**
 * Browser smoke + accessibility suite for the built bundle (#1239).
 * Serves `dist/` through `vite preview` — the same static tree
 * `kervan-web` serves from `ui/dist` — with no daemon attached, so
 * the shell must render and stay operable while its socket is down.
 * Rust-side serving conformance lives in
 * `kervan-web/tests/blackbox_conformance.rs`.
 */
export default defineConfig({
  testDir: "./e2e",
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: process.env.CI ? "list" : "line",
  use: {
    baseURL: "http://127.0.0.1:4173",
    trace: "retain-on-failure",
  },
  projects: [{ name: "chromium", use: { browserName: "chromium" } }],
  webServer: {
    command: "npm run build && npx vite preview --port 4173 --host 127.0.0.1",
    url: "http://127.0.0.1:4173",
    reuseExistingServer: !process.env.CI,
    timeout: 180_000,
  },
});
