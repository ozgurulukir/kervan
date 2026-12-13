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

  test("at the ceiling the textarea scrolls its own overflow", () => {
    // Not left to the UA default: the caret must stay reachable at max height.
    assert.match(read("style.css"), /#input\s*\{[^}]*overflow-y:\s*auto/);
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

  test("↑/↓ move the highlight; Tab accepts the highlighted command", async () => {
    await live(page);
    page.type("/");
    const active = () =>
      $eval(
        page,
        `document.querySelector(".slash-option.active .slash-option-name")?.textContent || ""`,
      );
    const first = active();
    const last = $eval(
      page,
      `[...document.querySelectorAll(".slash-option-name")].at(-1)?.textContent`,
    );
    keydown(page, "ArrowDown");
    const second = active();
    assert.notEqual(second, first, "↓ moves the highlight");
    assert.equal(
      $eval(
        page,
        `document.getElementById("input").getAttribute("aria-activedescendant")`,
      ),
      $eval(page, `document.querySelector(".slash-option.active")?.id`),
      "the combobox points at the highlighted option",
    );
    keydown(page, "ArrowUp");
    assert.equal(active(), first, "↑ moves back");
    keydown(page, "ArrowUp");
    assert.equal(active(), last, "↑ wraps to the last option");
    keydown(page, "ArrowDown");
    assert.equal(active(), first, "↓ wraps back to the first");
    keydown(page, "Tab");
    assert.equal(
      page.composer(),
      `${first} `,
      "Tab accepts the highlighted command",
    );
    assert.equal(menuOpen(), "false", "and closes the menu");
  });

  test("a privileged command says so to assistive tech", async () => {
    await live(page);
    page.type("/");
    const said = $eval(
      page,
      `(() => {
        const rows = [...document.querySelectorAll(".slash-option")];
        const locked = rows.filter(r => r.querySelector(".slash-option-lock"));
        const spoken = rows.filter(r => r.querySelector(".slash-option-privileged")?.textContent === "(privileged)");
        return locked.length + "/" + spoken.length;
      })()`,
    );
    const [locked, spoken] = said.split("/").map(Number);
    assert.ok(locked > 0, "some commands carry a lock");
    assert.equal(spoken, locked, "every lock has a spoken twin");
  });

  // The menu's Escape handler lives on the textarea. Once focus has left the
  // composer it can never fire, so the menu must not linger — and the a11y
  // layer must not keep yielding to it, or the press would close nothing.
  test("leaving the composer closes the menu", async () => {
    await live(page);
    page.type("/he");
    assert.equal(menuOpen(), "true");
    evalWith(
      page,
      {},
      `(() => { const el = document.getElementById("input");
        el.dispatchEvent(new window.FocusEvent("focusout", { bubbles: true })); })()`,
    );
    assert.equal(menuOpen(), "false", "focusout retires the menu");
    assert.equal(page.composer(), "/he", "the typed text is untouched");
  });

  test("an open menu never swallows Escape for the surface behind it", async () => {
    await live(page);
    evalWith(
      page,
      {},
      `document.getElementById("panel-overlay")?.classList.remove("hidden")`,
    );
    // A menu left visible while the composer does not hold the focus.
    evalWith(
      page,
      {},
      `(() => {
      const menu = document.getElementById("slash-menu");
      menu.appendChild(document.createElement("div")).className = "slash-option";
      menu.classList.remove("hidden");
      document.getElementById("btn-clear")?.focus();
    })()`,
    );
    const overlayHidden = () =>
      $eval(
        page,
        `String(document.getElementById("panel-overlay")?.classList.contains("hidden"))`,
      );
    keydown(page, "Escape");
    assert.equal(
      overlayHidden(),
      "true",
      "the press reaches the dismiss stack",
    );
    evalWith(
      page,
      {},
      `(() => {
        const menu = document.getElementById("slash-menu");
        menu.innerHTML = "";
        menu.classList.add("hidden");
        document.getElementById("input").focus();
      })()`,
    );
  });

  // The a11y stack's capture-phase Escape handler runs BEFORE the slash
  // menu's own capture-phase keydown on the textarea, so without an explicit
  // yield the first Escape would close the panel behind the composer and
  // leave the menu open over a closed panel. The menu must win exactly one
  // press and the a11y dismiss must then own the next (#1083).
  test("with a panel open, Escape dismisses the menu before the panel", async () => {
    await live(page);
    // The composer holds the focus, as it does whenever the menu is typed open.
    evalWith(page, {}, `document.getElementById("input").focus()`);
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

  test("↑ inside a multi-line draft moves the caret, not the history", async () => {
    await live(page);
    const draft = ["line one", "line two"].join("\n");
    page.window.eval(`(() => {
      const el = document.getElementById("input");
      el.value = ${JSON.stringify(draft)};
      el.dispatchEvent(new window.Event("input", { bubbles: true }));
      el.setSelectionRange(11, 11); // start of the second line
    })()`);
    keydown(page, "ArrowUp");
    assert.equal(page.composer(), draft, "the draft is not replaced mid-text");
    // On the first line, the same press recalls instead.
    evalWith(
      page,
      {},
      `document.getElementById("input").setSelectionRange(0, 0)`,
    );
    keydown(page, "ArrowUp");
    assert.notEqual(
      page.composer(),
      draft,
      "at the top boundary ↑ recalls history",
    );
  });

  test("history holds trimmed prompts and never the same one twice in a row", async () => {
    await live(page);
    const history = () =>
      evalWith(
        page,
        { cwd: ALPHA },
        `JSON.stringify(tabs.get(ctx.cwd).state.promptHistory)`,
      ) as string;
    const send = (text: string) => {
      page.window.eval(`(() => {
        document.getElementById("input").value = ${JSON.stringify(text)};
        sendMessage();
      })()`);
      page.inbound(ALPHA, { type: "stream", data: { type: "result" } });
    };
    send("  same prompt  ");
    send("same prompt");
    send("next prompt");
    // The SmartUI send path passes its prompt untrimmed; the composer path
    // already trims before submitPrompt, so only this one exercises it.
    page.window.eval(
      `window.dispatchEvent(new CustomEvent("smartui:send", { detail: "  padded prompt  " }))`,
    );
    page.inbound(ALPHA, { type: "stream", data: { type: "result" } });
    assert.deepEqual(JSON.parse(history()).slice(-3), [
      "same prompt",
      "next prompt",
      "padded prompt",
    ]);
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
    const stagedCount = () =>
      Number($eval(page, `document.querySelectorAll(".preview-thumb").length`));
    // Deterministic drain (#1113): a fixed sleep loses this race under
    // parallel load — the previous test's FileReader can still be in
    // flight after 30 ms, land after the clear below, and masquerade
    // as an out-of-composer paste staging. Poll until the staged count
    // is stable across consecutive checks (10 ms apart; a started read
    // is queued ahead of the next poll, so stability means no read is
    // pending), clear, then re-stabilize so a straggler landing during
    // the clear is absorbed into `base` instead of the assert window.
    const waitStable = async (what: string) => {
      let last = -1;
      await waitFor(page, what, () => {
        const now = stagedCount();
        const stable = now === last;
        last = now;
        return stable;
      });
    };
    await waitStable("previous test's staged image settled");
    evalWith(
      page,
      {},
      `(() => { clearPendingImages(); clearPendingDocuments(); })()`,
    );
    await waitStable("post-clear staged count stable");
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

  // One dialog per batch: a dropped folder of unknown types must not raise a
  // modal per file.
  test("a batch of unsupported files raises one refusal naming each", async () => {
    await live(page);
    await evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    const alerts = Number(
      await evalWith(
        page,
        {},
        `(() => {
          const make = (name) => new window.File(["x"], name, { type: "application/octet-stream" });
          const ev = new window.Event("drop", { bubbles: true, cancelable: true });
          Object.defineProperty(ev, "dataTransfer", {
            value: { files: [make("a.bin"), make("b.bin"), make("c.bin")], types: ["Files"] },
          });
          document.getElementById("input-area").dispatchEvent(ev);
          return window.__alerts.length;
        })()`,
      ),
    );
    assert.equal(alerts, 1, "one dialog for three refused files");
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    for (const name of ["a.bin", "b.bin", "c.bin"])
      assert.ok(said.includes(name), `${name} is named: ${said}`);
  });

  // Oversized documents in the same batch must join the single refusal
  // dialog with their size reason, not alert per file (#1089).
  test("an oversized batch raises one refusal naming each file and reason", async () => {
    await live(page);
    await evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    const alerts = Number(
      await evalWith(
        page,
        {},
        `(() => {
          const big = (name) => {
            const f = new window.File(["x"], name, { type: "application/pdf" });
            Object.defineProperty(f, "size", { value: 11 * 1024 * 1024 });
            return f;
          };
          const unknown = new window.File(["x"], "mystery.xyz", { type: "application/octet-stream" });
          const ev = new window.Event("drop", { bubbles: true, cancelable: true });
          Object.defineProperty(ev, "dataTransfer", {
            value: { files: [unknown, big("big1.pdf"), big("big2.pdf")], types: ["Files"] },
          });
          document.getElementById("input-area").dispatchEvent(ev);
          return window.__alerts.length;
        })()`,
      ),
    );
    assert.equal(alerts, 1, "one dialog for the mixed refused batch");
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    for (const name of ["mystery.xyz", "big1.pdf", "big2.pdf"])
      assert.ok(said.includes(name), `${name} is named: ${said}`);
    assert.ok(said.includes("10 MB"), `the size limit is named: ${said}`);
  });

  // The document picker is the other entry point for the same refusal
  // (#1089): a batch of oversized files selected there must raise the
  // single batched dialog, not one per file. jsdom cannot construct a
  // DataTransfer, so the selection is installed as the input's `files`
  // and the real `change` listener does the rest.
  test("the document picker raises one refusal for a batch of oversized files", async () => {
    await live(page);
    await evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    const alerts = Number(
      await evalWith(
        page,
        {},
        `(() => {
          const big = (name) => {
            const f = new window.File(["x"], name, { type: "application/pdf" });
            Object.defineProperty(f, "size", { value: 11 * 1024 * 1024 });
            return f;
          };
          const docInput = document.getElementById("docInput");
          Object.defineProperty(docInput, "files", {
            value: [big("pick-big1.pdf"), big("pick-big2.pdf")],
            configurable: true,
          });
          docInput.dispatchEvent(new window.Event("change", { bubbles: true }));
          return window.__alerts.length;
        })()`,
      ),
    );
    assert.equal(alerts, 1, "one dialog for the picked oversized batch");
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    for (const name of ["pick-big1.pdf", "pick-big2.pdf"])
      assert.ok(said.includes(name), `${name} is named: ${said}`);
    assert.ok(said.includes("10 MB"), `the size limit is named: ${said}`);
  });

  // Mixed picker batch (#1089): the oversized files refuse in one dialog
  // while the valid document in the same selection still stages — the
  // batch refusal must not abort staging of the files it accepts.
  test("a mixed picker batch refuses oversized files in one dialog and stages the valid document", async () => {
    await live(page);
    evalWith(page, {}, `(() => { clearPendingDocuments(); })()`);
    await evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    const baseDocs = Number(
      $eval(page, `document.querySelectorAll(".preview-doc-wrap").length`),
    );
    const alerts = Number(
      await evalWith(
        page,
        {},
        `(() => {
          const big = (name) => {
            const f = new window.File(["x"], name, { type: "application/pdf" });
            Object.defineProperty(f, "size", { value: 11 * 1024 * 1024 });
            return f;
          };
          const good = new window.File(["x"], "good.pdf", { type: "application/pdf" });
          const docInput = document.getElementById("docInput");
          Object.defineProperty(docInput, "files", {
            value: [big("huge1.pdf"), good, big("huge2.pdf")],
            configurable: true,
          });
          docInput.dispatchEvent(new window.Event("change", { bubbles: true }));
          return window.__alerts.length;
        })()`,
      ),
    );
    assert.equal(alerts, 1, "one dialog for the refused files in the batch");
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    for (const name of ["huge1.pdf", "huge2.pdf"])
      assert.ok(said.includes(name), `${name} is named: ${said}`);
    assert.ok(said.includes("10 MB"), `the size limit is named: ${said}`);
    await waitFor(
      page,
      "valid picked document staged",
      () =>
        Number(
          $eval(page, `document.querySelectorAll(".preview-doc-wrap").length`),
        ) > baseDocs,
    );
    assert.equal(
      Number(
        $eval(page, `document.querySelectorAll(".preview-doc-wrap").length`),
      ),
      baseDocs + 1,
      "exactly the valid document staged",
    );
    const preview = $eval(
      page,
      `document.getElementById("docPreview")?.textContent || ""`,
    );
    assert.ok(
      preview.includes("good.pdf"),
      `the valid document is in the preview: ${preview}`,
    );
    assert.ok(
      !preview.includes("huge1.pdf") && !preview.includes("huge2.pdf"),
      `refused documents did not stage: ${preview}`,
    );
  });

  // The image picker shares the batched refusal (#1089): unsupported
  // files selected there raise one dialog naming each, staging nothing.
  test("the image picker raises one refusal for a batch of unsupported files", async () => {
    await live(page);
    await evalWith(
      page,
      {},
      `(() => { window.__alerts = []; window.alert = (m) => window.__alerts.push(String(m)); })()`,
    );
    const baseThumbs = Number(
      $eval(page, `document.querySelectorAll(".preview-thumb").length`),
    );
    const alerts = Number(
      await evalWith(
        page,
        {},
        `(() => {
          const imageInput = document.getElementById("imageInput");
          Object.defineProperty(imageInput, "files", {
            value: [
              new window.File(["x"], "note.txt", { type: "text/plain" }),
              new window.File(["x"], "data.json", { type: "application/json" }),
            ],
            configurable: true,
          });
          imageInput.dispatchEvent(new window.Event("change", { bubbles: true }));
          return window.__alerts.length;
        })()`,
      ),
    );
    assert.equal(alerts, 1, "one dialog for the picked unsupported batch");
    const said = $eval(page, `(window.__alerts || []).join(" | ")`);
    for (const name of ["note.txt", "data.json"])
      assert.ok(said.includes(name), `${name} is named: ${said}`);
    assert.equal(
      Number($eval(page, `document.querySelectorAll(".preview-thumb").length`)),
      baseThumbs,
      "nothing staged from the image picker",
    );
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
