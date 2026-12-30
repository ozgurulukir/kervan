import { expect, test } from "@playwright/test";

/**
 * Production-bundle regression (#1432): the real vendored mermaid and
 * DOMPurify scripts from `dist/` must render a sanitized diagram for
 * both Causal and Team DAG views. `vite preview` serves the static tree
 * without CSP headers; same-origin `script-src 'self'` conformance is
 * covered by `check-csp.mjs` and `kervan-web/src/security_headers.rs`.
 * A fake same-origin `/ws` socket stands in for the daemon so no live
 * daemon or real state store is touched.
 */
test("Graph & DAG renders sanitized SVG from the built bundle", async ({
  page,
}) => {
  await page.addInitScript(() => {
    class FakeWebSocket {
      static CONNECTING = 0;
      static OPEN = 1;
      static CLOSING = 2;
      static CLOSED = 3;
      readyState = 1;
      onopen: (() => void) | null = null;
      onmessage: ((event: { data: string }) => void) | null = null;
      onerror: (() => void) | null = null;
      onclose: (() => void) | null = null;
      constructor(_url: string) {
        setTimeout(() => this.onopen?.(), 0);
      }
      send(raw: string) {
        const frame = JSON.parse(raw) as { method?: string };
        const reply = (data: unknown) =>
          setTimeout(
            () =>
              this.onmessage?.({
                data: JSON.stringify({
                  type: "rpcResult",
                  method: frame.method,
                  data,
                }),
              }),
            0,
          );
        if (frame.method === "catalogWhy") {
          reply({ target_urn: "urn:artifact:9", chain: [] });
        } else if (frame.method === "teamList") {
          reply({
            teams: [
              {
                status: "running",
                agents: [{ id: "a1", name: "One", dependencies: [] }],
              },
            ],
          });
        }
      }
      close() {
        this.readyState = 3;
      }
    }
    (window as unknown as { WebSocket: unknown }).WebSocket = FakeWebSocket;
  });

  const purifyRequests: string[] = [];
  page.on("request", (request) => {
    if (request.url().includes("/vendor/purify.min.js"))
      purifyRequests.push(request.url());
  });

  await page.goto("/");
  await page.locator('#icon-rail button[aria-label="Graph"]').click();
  await page.locator(".graph-urn-input").fill("urn:artifact:9");
  await page.getByRole("button", { name: "Fetch", exact: true }).click();

  const output = page.locator(".graph-mermaid-output");
  await expect(output.locator("svg")).toBeVisible({ timeout: 30_000 });
  await expect(output.locator(".panel-error")).toHaveCount(0);
  expect(purifyRequests.length).toBeGreaterThan(0);

  await page.getByRole("button", { name: "Team DAG" }).click();
  await expect(output.locator("svg")).toBeVisible({ timeout: 30_000 });
  await expect(output.locator(".panel-error")).toHaveCount(0);
});
