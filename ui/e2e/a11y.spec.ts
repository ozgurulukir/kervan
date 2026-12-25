import AxeBuilder from "@axe-core/playwright";
import { expect, test, type Page } from "@playwright/test";

/**
 * Accessibility gate for the built shell (#1239): axe must report
 * no serious or critical violations on the resting shell or with
 * a management panel open. Moderate/minor findings stay visible in
 * the report but do not fail the gate — the token palette has
 * known below-AA pairs under operator review (docs/internals/README.md).
 */
async function seriousOrCritical(page: Page) {
  const results = await new AxeBuilder({ page }).analyze();
  return results.violations.filter(
    (violation) =>
      violation.impact === "serious" || violation.impact === "critical",
  );
}

test.describe("Kervan shell accessibility", () => {
  test("resting shell has no serious or critical violations", async ({
    page,
  }) => {
    await page.goto("/");
    await expect(page.locator("#root .app-root")).toBeVisible();
    const violations = await seriousOrCritical(page);
    expect(
      violations.map((v) => `${v.id}: ${v.help}`),
      "serious/critical axe violations on the resting shell",
    ).toEqual([]);
  });

  test("open panel keeps the dialog labelled and violation-free", async ({
    page,
  }) => {
    await page.goto("/");
    await page.locator('#icon-rail button[aria-label="Memory"]').click();
    await expect(page.locator("#panel-overlay")).toBeVisible();
    const dialog = page.locator("#panel-overlay");
    await expect(dialog).toHaveAttribute("role", "dialog");
    await expect(dialog).toHaveAttribute("aria-modal", "true");
    await expect(dialog).toHaveAttribute("aria-labelledby", "panel-title");
    const violations = await seriousOrCritical(page);
    expect(
      violations.map((v) => `${v.id}: ${v.help}`),
      "serious/critical axe violations with a panel open",
    ).toEqual([]);
  });
});
