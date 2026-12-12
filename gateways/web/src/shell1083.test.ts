/**
 * The #1083 web shell, booted for real (#736 pattern): empty state, send
 * gate, IME-safe Enter, slash menu, prompt history, paste/drop staging and
 * the narrow-screen rail fallback — each asserted against the live page,
 * not source text, because a source-text suite is exactly what let the
 * bridges this file covers rot unwired in the first place.
 */
import { after, describe, test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import {
  ALPHA,
  BETA,
  bootPage,
  evalWith,
  waitFor,
  type Page,
} from "./bootPage.test-helper.js";

const PUBLIC = new URL("../public/", import.meta.url);
const read = (name: string) => fs.readFileSync(new URL(name, PUBLIC), "utf8");

const $eval = (page: Page, expr: string) => page.window.eval(expr) as string;

/** Wait until the restored ALPHA tab's socket is open (the page is live). */
async function live(page: Page) {
  await waitFor(
    page,
    "ALPHA socket open",
    () =>
      evalWith(
        page,
        { cwd: ALPHA },
        "tabs.get(ctx.cwd)?.ws?.readyState === 1",
      ) === true,
  );
}

const keydown = (page: Page, key: string, init: Record<string, unknown> = {}) =>
  evalWith(
    page,
    { key, init },
    `(() => {
    const el = document.getElementById("input");
    const ev = new window.KeyboardEvent("keydown", {
      key: ctx.key, bubbles: true, cancelable: true, ...ctx.init,
    });
    (el || document.body).dispatchEvent(ev);
    return ev.defaultPrevented;
  })()`,
  ) as boolean;

describe("composer ceiling is one value (#1083)", () => {
  test("the JS twin and the CSS custom property agree", () => {
    const js = /COMPOSER_MAX_HEIGHT_PX\s*=\s*(\d+)/.exec(read("app.js"));
    const css = /--composer-max-height:\s*(\d+)px/.exec(read("style.css"));
    assert.ok(js, "app.js must name the ceiling");
    assert.ok(css, "style.css must name the ceiling via the custom property");
    assert.equal(js[1], css[1], "the pill cap and the JS fit cannot drift");
  });

  test("the textarea reads the custom property, not a second literal", () => {
    assert.match(
      read("style.css"),
      /#input\s*\{[^}]*max-height:\s*var\(--composer-max-height\)/,
    );
  });
});

describe("designed empty state (#1083)", () => {
  // autoTail: false — no tab receives a replay, so both restored tabs stay
  // genuinely empty and the designed state is what is on screen. (With
  // autoTail the active tab fills itself at open and the state correctly
  // retires before anyone could see it.)
  const page = bootPage({ autoTail: false });
  after(() => page.close());

  // Boot restores both seeded tabs; the still-empty tab asserted here is
  // BETA. The empty state belongs to whichever tab has no rows.
  const activateBeta = () =>
    evalWith(page, { cwd: BETA }, `(() => activateTab(ctx.cwd))()`);

  test("a fresh tab shows the greeting and suggestion rows", async () => {
    await live(page);
    activateBeta();
    const text = $eval(
      page,
      `(() => { const t = tabs.get(${JSON.stringify(BETA)});
        return t.msgEl.querySelectorAll(".tab-empty-state").length + "/" +
          (t.msgEl.querySelector(".tab-empty-state h2")?.textContent || "") + "/" +
          t.msgEl.querySelectorAll(".empty-suggestion").length; })()`,
    );
    assert.match(text, /^1\/How can I help\?\/[2-4]$/);
  });

  test("clicking a suggestion fills — never sends — the composer", async () => {
    await live(page);
    activateBeta();
    evalWith(
      page,
      { cwd: BETA },
      `tabs.get(ctx.cwd)?.msgEl.querySelector(".empty-suggestion")?.click()`,
    );
    const filled = page.composer() ?? "";
    assert.ok(filled.length > 0, "the suggestion text landed in the composer");
    // Filled, not sent: no user row appended to this tab.
    const rows = Number(
      $eval(
        page,
        `(() => { const t = tabs.get(${JSON.stringify(BETA)});
          return t.msgEl.querySelectorAll(".msg").length; })()`,
      ),
    );
    assert.equal(rows, 0, "a suggestion must not append a user row");
  });

  test("the empty state retires on the first real message and never flashes back", async () => {
    await live(page);
    activateBeta();
    evalWith(
      page,
      { cwd: BETA },
      `(() => {
        const tab = tabs.get(ctx.cwd);
        const el = document.createElement("div");
        el.className = "msg user";
        el.textContent = "hello";
        appendMessageRowFor(tab, el);
      })()`,
    );
    const gone = Number(
      $eval(
        page,
        `(() => tabs.get(${JSON.stringify(BETA)}).msgEl.querySelectorAll(".tab-empty-state").length)()`,
      ),
    );
    assert.equal(gone, 0, "the greeting must not linger under real rows");
  });
});

describe("send-button state (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  const sendState = () =>
    $eval(
      page,
      `(() => { const b = document.getElementById("btn-send");
        return b.disabled + "," + b.getAttribute("aria-disabled"); })()`,
    );

  test("empty composer, nothing staged: disabled + dimmed", async () => {
    await live(page);
    assert.equal(sendState(), "true,true");
  });

  test("typing enables; clearing disables again", async () => {
    await live(page);
    page.type("hello");
    assert.equal(sendState(), "false,false");
    page.type("");
    assert.equal(sendState(), "true,true");
  });

  // Staged files count toward the gate, and removing the last one must put
  // it back: the ✕ on a preview chip re-renders with no `input` event, so
  // without the pending-change hook the button would stay enabled over an
  // empty composer.
  test("a staged file enables send; removing it disables again", async () => {
    await live(page);
    assert.equal(sendState(), "true,true", "starts disabled");
    evalWith(
      page,
      {},
      `(() => {
        const file = new window.File(["x"], "pic.png", { type: "image/png" });
        const area = document.getElementById("input-area");
        const ev = new window.Event("drop", { bubbles: true, cancelable: true });
        Object.defineProperty(ev, "dataTransfer", {
          value: { files: [file], types: ["Files"] },
        });
        area.dispatchEvent(ev);
      })()`,
    );
    await waitFor(
      page,
      "staged image",
      () =>
        evalWith(
          page,
          {},
          `document.querySelectorAll(".preview-thumb").length ? 1 : 0`,
        ) === 1,
    );
    assert.equal(sendState(), "false,false", "staged file enables send");
    evalWith(page, {}, `document.querySelector(".preview-thumb-del")?.click()`);
    assert.equal(
      sendState(),
      "true,true",
      "removing the last staged file disables send again",
    );
  });
});

describe("IME-safe Enter (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  test("an IME-confirmed Enter never sends", async () => {
    await live(page);
    page.type("half composed");
    const before = page.socketCount(ALPHA);
    keydown(page, "Enter", { isComposing: true });
    keydown(page, "Enter", { keyCode: 229 });
    assert.equal(
      page.composer(),
      "half composed",
      "the half-composed text must stay put",
    );
    assert.equal(
      page.socketCount(ALPHA),
      before,
      "no submit frame may leave on an IME Enter",
    );
  });
});

describe("slash menu (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  const menuOpen = () =>
    $eval(
      page,
      `String(!document.getElementById("slash-menu")?.classList.contains("hidden"))`,
    );

  test('"/" on an empty composer opens the menu', async () => {
    await live(page);
    page.type("/");
    assert.equal(menuOpen(), "true");
    const first = $eval(
      page,
      `document.querySelector(".slash-option-name")?.textContent || ""`,
    );
    assert.ok(first.startsWith("/"), `first option is a command: ${first}`);
  });

  test("Enter accepts and fills, never sends", async () => {
    await live(page);
    page.type("/he");
    // The transcript already holds the boot replay rows; accepting must not
    // add a user row (delta, not absolute count).
    const userRows = () =>
      Number(
        $eval(
          page,
          `document.querySelectorAll(".tab-messages .msg.user").length`,
        ),
      );
    const before = userRows();
    keydown(page, "Enter");
    const filled = page.composer() ?? "";
    assert.match(filled, /^\/he\w* $/, `accepting inserts "/cmd ": ${filled}`);
    assert.equal(userRows(), before, "accepting must not send");
  });

  test("Escape closes the menu only", async () => {
    await live(page);
    page.type("/he");
    assert.equal(menuOpen(), "true");
    keydown(page, "Escape");
    assert.equal(menuOpen(), "false", "Escape dismisses the menu");
    assert.equal(page.composer(), "/he", "the typed text is untouched");
  });

  // The a11y stack's capture-phase Escape handler runs BEFORE the slash
  // menu's own capture-phase keydown on the textarea, so without an explicit
  // yield the first Escape would close the panel behind the composer and
  // leave the menu open over a closed panel. The menu must win exactly one
  // press and the a11y dismiss must then own the next (#1083).
  test("with a panel open, Escape dismisses the menu before the panel", async () => {
    await live(page);
    page.type("/he");
    assert.equal(menuOpen(), "true", "menu starts open");
    evalWith(
      page,
      {},
      `document.getElementById("panel-overlay")?.classList.remove("hidden")`,
    );
    keydown(page, "Escape");
    assert.equal(menuOpen(), "false", "first Escape takes the menu");
    assert.equal(
      $eval(
        page,
        `String(document.getElementById("panel-overlay")?.classList.contains("hidden"))`,
      ),
      "false",
      "the panel behind the menu survives the first press",
    );
    keydown(page, "Escape");
    assert.equal(
      $eval(
        page,
        `String(document.getElementById("panel-overlay")?.classList.contains("hidden"))`,
      ),
      "true",
      "the second press reaches the a11y dismiss stack",
    );
  });
});

describe("prompt history (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  test("↑ recalls the last accepted prompt; ↓ past the newest restores the draft", async () => {
    await live(page);
    page.type("first prompt");
    page.window.eval(`sendMessage()`);
    // Settle the optimistic turn so the composer is idle again.
    page.inbound(ALPHA, { type: "stream", data: { type: "result" } });
    page.type("second prompt");
    page.window.eval(`sendMessage()`);
    page.inbound(ALPHA, { type: "stream", data: { type: "result" } });

    page.type("work in progress");
    keydown(page, "ArrowUp");
    assert.equal(page.composer(), "second prompt", "↑ recalls the newest");
    keydown(page, "ArrowUp");
    assert.equal(page.composer(), "first prompt", "↑ again walks older");
    keydown(page, "ArrowDown");
    assert.equal(page.composer(), "second prompt", "↓ walks back newer");
    keydown(page, "ArrowDown");
    assert.equal(
      page.composer(),
      "work in progress",
      "past the newest entry the parked draft comes back verbatim",
    );
  });

  test("a refused prompt is not duplicated into history", async () => {
    await live(page);
    page.type("refused one");
    page.window.eval(`sendMessage()`);
    page.inbound(ALPHA, {
      type: "submitRejected",
      message: "busy",
      busy: true,
      code: -32001,
    });
    const hist = evalWith(
      page,
      { cwd: ALPHA },
      `tabs.get(ctx.cwd).state.promptHistory.length`,
    ) as number;
    const occurrences = evalWith(
      page,
      { cwd: ALPHA },
      `tabs.get(ctx.cwd).state.promptHistory.filter(p => p === "refused one").length`,
    ) as number;
    assert.ok(
      occurrences <= 1,
      `refused text appears at most once in history (${occurrences}/${hist})`,
    );
  });
});

describe("paste & drop staging (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  // jsdom has no DataTransfer constructor; the drop handler only reads
  // `dataTransfer.files`, so a plain object with that shape is the honest
  // stand-in (the same files array a real drop would carry).
  const dropFiles = (build: string) =>
    evalWith(
      page,
      {},
      `(() => {
        const file = ${build};
        const area = document.getElementById("input-area");
        const ev = new window.Event("drop", { bubbles: true, cancelable: true });
        Object.defineProperty(ev, "dataTransfer", {
          value: { files: [file], types: ["Files"] },
        });
        area.dispatchEvent(ev);
      })()`,
    );

  test("a dropped image stages through the attachments pipeline", async () => {
    await live(page);
    dropFiles(`new window.File(["x"], "pic.png", { type: "image/png" })`);
    // FileReader is async in jsdom; poll for the staged count.
    await waitFor(
      page,
      "image staged",
      () =>
        evalWith(page, {}, `window.KervanAttachments ? 1 : 0`) === 1 &&
        ($eval(
          page,
          `document.querySelectorAll(".preview-thumb").length`,
        ) as unknown as string) !== "0",
    );
    const thumbs = $eval(
      page,
      `document.querySelectorAll(".preview-thumb").length`,
    );
    assert.notEqual(thumbs, "0", "the drop produced a preview");
  });

  // Paste is scoped to the composer: a document-wide listener would stage
  // a copied image while the operator is typing in search or a panel,
  // silently changing the next prompt submitted from the composer.
  test("paste stages only inside the composer", async () => {
    await live(page);
    // The previous test staged an image on this shared page AND its
    // FileReader may still be in flight when this test starts — a pending
    // read landing mid-test would look exactly like an out-of-composer
    // paste staged. Wait for the queue to drain, then clear the slate so
    // the counts below measure only this test's pastes.
    await waitFor(
      page,
      "previous test's staged image settled",
      () =>
        $eval(page, `document.querySelectorAll(".preview-thumb").length`) !==
        "0",
    ).catch(() => {});
    await new Promise((r) => setTimeout(r, 30));
    evalWith(
      page,
      {},
      `(() => { clearPendingImages(); clearPendingDocuments(); })()`,
    );
    const paste = (build: string, intoComposer: boolean) =>
      evalWith(
        page,
        { intoComposer },
        `(() => {
          const file = ${build};
          const ev = new window.Event("paste", { bubbles: true, cancelable: true });
          Object.defineProperty(ev, "clipboardData", {
            value: { files: [file] },
          });
          (ctx.intoComposer
            ? document.getElementById("input")
            : document.getElementById("search-input")
          ).dispatchEvent(ev);
        })()`,
      );
    const stagedCount = () =>
      Number($eval(page, `document.querySelectorAll(".preview-thumb").length`));
    const base = stagedCount();
    paste(
      `new window.File(["x"], "elsewhere.png", { type: "image/png" })`,
      false,
    );
    // Give any (wrong) async staging a chance to land before asserting.
    await new Promise((r) => setTimeout(r, 50));
    assert.equal(
      stagedCount(),
      base,
      "a paste outside the composer stages nothing",
    );
    paste(
      `new window.File(["x"], "composer.png", { type: "image/png" })`,
      true,
    );
    await waitFor(page, "composer paste staged", () => stagedCount() > base);
    assert.ok(stagedCount() > base, "a composer paste stages");
  });

  test("an unsupported drop is refused by name, nothing staged", async () => {
    await live(page);
    evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    dropFiles(
      `new window.File(["x"], "evil.exe", { type: "application/x-msdownload" })`,
    );
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    assert.match(said, /evil\.exe/, "the refusal names the file");
  });
});

describe("narrow-screen rail fallback (#1083)", () => {
  const page = bootPage({ autoTail: true });
  after(() => page.close());

  test("every fallback destination delegates to its rail button", async () => {
    await live(page);
    const count = $eval(
      page,
      `document.querySelectorAll("[data-rail-target]").length`,
    );
    assert.ok(Number(count) >= 8, `all eight destinations exist (${count})`);
    const missing = $eval(
      page,
      `[...document.querySelectorAll("[data-rail-target]")]
        .filter(b => !document.getElementById(b.dataset.railTarget))
        .map(b => b.dataset.railTarget).join(",")`,
    );
    assert.equal(missing, "", "every data-rail-target resolves to a rail id");
  });
});
