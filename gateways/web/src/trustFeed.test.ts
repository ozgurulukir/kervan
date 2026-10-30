// Workspace-trust records on the fleet activity feed (Faz 3). The card
// flow lives in trustCard.test.ts; this file covers the feed surface the
// same events reach: every workspace.untrusted / trust.* record the
// daemon emits (engine/trust/events.rs) renders in the activity feed with
// a security-salient tone and a distinct emoji badge whose tooltip names
// the workspace. Static import of the browser IIFE public/smartui.js via
// the stub-window harness (see smartuiTestSetup.ts), matching
// smartuiFeed.test.ts; event shapes mirror the JSONL wire format with the
// extras merged flat beside kind (mesh/events_feed.rs).
import assert from "node:assert/strict";
import { describe, test } from "node:test";
import { stubWindow } from "./smartuiTestSetup.js";
import "../public/smartui.js";

interface FeedApi {
  feedTone: (ev: unknown) => string;
  feedTrustBadge: (ev: unknown) => { icon: string; tooltip: string } | null;
}

function loadSmartUi(): FeedApi {
  const api = stubWindow.SmartUI as FeedApi | undefined;
  assert.ok(api, "smartui.js must publish window.SmartUI on import");
  return api;
}

const ev = (kind: string, extra: object = {}) => ({
  ts: "2026-10-30T00:00:00Z",
  kind,
  ...extra,
});

describe("feedTone — trust family", () => {
  test("each trust kind takes its decision polarity", async () => {
    const ui = loadSmartUi();
    assert.equal(ui.feedTone(ev("trust.granted")), "accent");
    assert.equal(ui.feedTone(ev("trust.revoked")), "error");
    assert.equal(ui.feedTone(ev("trust.blocked")), "error");
    assert.equal(ui.feedTone(ev("trust.prompted")), "warn");
    assert.equal(ui.feedTone(ev("workspace.untrusted")), "warn");
  });

  test("an explicit ok:false still wins over trust kinds", async () => {
    const ui = loadSmartUi();
    assert.equal(ui.feedTone(ev("trust.granted", { ok: false })), "error");
  });

  test("existing non-trust toning is unchanged", async () => {
    const ui = loadSmartUi();
    assert.equal(ui.feedTone(ev("session.wake")), "accent");
    assert.equal(ui.feedTone(ev("mailbox.delivered")), "info");
    assert.equal(ui.feedTone(ev("task.completed")), "ok");
  });
});

describe("feedTrustBadge", () => {
  test("non-trust kinds carry no badge", async () => {
    const ui = loadSmartUi();
    assert.equal(ui.feedTrustBadge(ev("session.wake")), null);
    assert.equal(ui.feedTrustBadge(ev("task.completed")), null);
    assert.equal(ui.feedTrustBadge(null), null);
    assert.equal(ui.feedTrustBadge(undefined), null);
    assert.equal(ui.feedTrustBadge(ev(null as unknown as string)), null);
  });

  test("a grant badges 🛡️ and tooltips path + scope + via", async () => {
    const ui = loadSmartUi();
    const badge = ui.feedTrustBadge(
      ev("trust.granted", {
        canonical_path: "/srv/repo",
        scope: "full",
        via: "web",
      }),
    );
    assert.ok(badge, "granted events must badge");
    assert.equal(badge.icon, "\u{1F6E1}\uFE0F");
    assert.equal(badge.tooltip, "/srv/repo \u00B7 scope=full \u00B7 via=web");
  });

  test("a revocation badges 🔴 and tooltips the revoked path", async () => {
    const ui = loadSmartUi();
    const badge = ui.feedTrustBadge(
      ev("trust.revoked", { canonical_path: "/srv/repo" }),
    );
    assert.ok(badge, "revoked events must badge");
    assert.equal(badge.icon, "\u{1F534}");
    assert.equal(badge.tooltip, "/srv/repo");
  });

  test("shadow-mode sightings and refusals tooltip path (+reason)", async () => {
    const ui = loadSmartUi();
    const seen = ui.feedTrustBadge(
      ev("workspace.untrusted", { canonical_path: "/tmp/cloned-repo" }),
    );
    assert.ok(seen);
    assert.equal(seen.icon, "\u26A0\uFE0F");
    assert.equal(seen.tooltip, "/tmp/cloned-repo");

    const blocked = ui.feedTrustBadge(
      ev("trust.blocked", {
        canonical_path: "/srv/repo",
        reason: "headless",
      }),
    );
    assert.ok(blocked);
    assert.equal(blocked.icon, "\u26D4\uFE0F");
    assert.equal(blocked.tooltip, "/srv/repo \u00B7 reason=headless");
  });

  test("records missing extras degrade the tooltip to the kind", async () => {
    const ui = loadSmartUi();
    const badge = ui.feedTrustBadge(ev("trust.prompted"));
    assert.ok(badge);
    assert.equal(badge.icon, "\u{1F6E1}\uFE0F");
    assert.equal(badge.tooltip, "trust.prompted");
  });
});
