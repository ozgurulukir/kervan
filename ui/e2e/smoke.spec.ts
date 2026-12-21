import { expect, test } from "@playwright/test";

/**
 * Shell smoke against the built bundle with no daemon behind it
 * (#1239): rendering, rail navigation, panel overlay lifecycle,
 * and composer reachability must not depend on a live socket.
 */
test.describe("Kervan shell smoke", () => {
  test("boots the SolidJS shell with toolbar, rail, and composer", async ({
    page,
  }) => {
    await page.goto("/");
    await expect(page).toHaveTitle(/Kervan/);
    await expect(page.locator("#root .app-root")).toBeVisible();
    await expect(page.locator(".app-toolbar select")).toBeVisible();
    await expect(page.locator("#icon-rail")).toBeVisible();
    for (const label of [
      "Model",
      "Memory",
      "Cron",
      "Tasks",
      "Live",
      "Graph",
      "Mailbox",
      "MCP",
      "Projects",
      "Diff",
    ]) {
      await expect(
        page.locator(`#icon-rail button[aria-label="${label}"]`),
      ).toBeVisible();
    }
    await expect(page.locator("#input")).toBeVisible();
    await expect(page.locator("#sidebar")).toBeVisible();
  });

  test("opens and closes the Memory panel with click and Escape", async ({
    page,
  }) => {
    await page.goto("/");
    await page.locator('#icon-rail button[aria-label="Memory"]').click();
    await expect(page.locator("#panel-overlay")).toBeVisible();
    await expect(page.locator("#panel-title")).toContainText(
      "Memory Management",
    );
    await expect(page.locator("#panel-close")).toBeVisible();
    await page.keyboard.press("Escape");
    await expect(page.locator("#panel-overlay")).toHaveCount(0);
  });

  test("composer accepts typed text without a daemon", async ({ page }) => {
    await page.goto("/");
    const input = page.locator("#input");
    await input.click();
    await input.fill("hello from smoke");
    await expect(input).toHaveValue("hello from smoke");
  });
});
