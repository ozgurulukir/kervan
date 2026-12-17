/** #1201: quoted media is attached or explicitly noticed, never silently dropped. */
import { describe, test } from "node:test";
import assert from "node:assert/strict";
import {
  QUOTED_MEDIA_DISABLED,
  QUOTED_MEDIA_FAILED,
  QUOTED_MEDIA_QUEUE_FULL,
  QUOTED_MEDIA_UNSUPPORTED,
  handleQuotedMedia,
  quotedMediaKind,
  quotedMessage,
  wrapQuotedMessage,
  type QuotedMediaDeps,
  type QuotedMediaEntry,
} from "./quotedMedia.js";

function inbound(quoted: Record<string, unknown>): unknown {
  return {
    key: { remoteJid: "123@g.us", id: "ABC" },
    message: {
      extendedTextMessage: {
        text: "look at this",
        contextInfo: { quotedMessage: quoted },
      },
    },
  };
}

interface Seam {
  deps: QuotedMediaDeps;
  notices: string[];
  entries: QuotedMediaEntry[];
  wrapped: unknown[];
  cleaned: string[];
}

function seam(options: {
  enabled?: boolean;
  image?: string | null;
  document?: { attachment: unknown; fileName: string } | null;
  accept?: boolean;
}): Seam {
  const notices: string[] = [];
  const entries: QuotedMediaEntry[] = [];
  const wrapped: unknown[] = [];
  const cleaned: string[] = [];
  const deps: QuotedMediaDeps = {
    enabled: options.enabled ?? true,
    downloadImage: async (w) => {
      wrapped.push(w);
      return options.image === undefined ? "/tmp/quoted.png" : options.image;
    },
    uploadDocument: async (w) => {
      wrapped.push(w);
      return options.document === undefined
        ? { attachment: { mimeType: "application/pdf" }, fileName: "q.pdf" }
        : options.document;
    },
    submit: (entry) => {
      entries.push(entry);
      return options.accept ?? true;
    },
    notify: async (text) => {
      notices.push(text);
    },
    cleanupImage: (path) => cleaned.push(path),
  };
  return { deps, notices, entries, wrapped, cleaned };
}

describe("quoted media recovery (#1201)", () => {
  test("classifies image, document, unsupported and plain quotes", () => {
    assert.equal(quotedMediaKind({ imageMessage: {} }), "image");
    assert.equal(quotedMediaKind({ documentMessage: {} }), "document");
    assert.equal(
      quotedMediaKind({
        documentWithCaptionMessage: { message: { documentMessage: {} } },
      }),
      "document",
    );
    assert.equal(quotedMediaKind({ videoMessage: {} }), "unsupported");
    assert.equal(quotedMediaKind({ extAdHocCallMessage: {} }), "none");
    assert.equal(
      quotedMessage(inbound({ imageMessage: {} }))?.imageMessage !== undefined,
      true,
    );
    assert.equal(quotedMessage({ message: {} }), null);
  });

  test("wrap keeps the original key so Baileys can resolve the quote", () => {
    const msg = inbound({ imageMessage: {} });
    const quoted = quotedMessage(msg);
    assert.ok(quoted);
    const wrapped = wrapQuotedMessage(msg, quoted);
    assert.ok(wrapped);
    assert.deepEqual(
      Reflect.get(wrapped as object, "key"),
      Reflect.get(msg as object, "key"),
    );
  });

  test("quoted image is downloaded, submitted with the path and no notice", async () => {
    const s = seam({});
    const handled = await handleQuotedMedia(
      inbound({ imageMessage: {} }),
      "what is this?",
      s.deps,
    );
    assert.equal(handled, true);
    assert.deepEqual(s.notices, []);
    assert.equal(s.entries.length, 1);
    assert.match(s.entries[0].prompt, /what is this\?/);
    assert.match(s.entries[0].prompt, /\[Image path: \/tmp\/quoted\.png\]/);
    assert.equal(s.wrapped.length, 1);
  });

  test("quoted document is uploaded and attached", async () => {
    const s = seam({});
    const handled = await handleQuotedMedia(
      inbound({ documentMessage: {} }),
      "",
      s.deps,
    );
    assert.equal(handled, true);
    assert.equal(s.entries.length, 1);
    assert.equal(s.entries[0].attachments?.length, 1);
    assert.match(s.entries[0].prompt, /quoted document/);
  });

  test("unsupported, disabled and failed quotes always notify", async () => {
    const unsupported = seam({});
    assert.equal(
      await handleQuotedMedia(
        inbound({ videoMessage: {} }),
        "x",
        unsupported.deps,
      ),
      true,
    );
    assert.deepEqual(unsupported.notices, [QUOTED_MEDIA_UNSUPPORTED]);
    assert.deepEqual(
      unsupported.entries.map((e) => e.prompt),
      ["x"],
    );

    const disabled = seam({ enabled: false });
    assert.equal(
      await handleQuotedMedia(
        inbound({ imageMessage: {} }),
        "x",
        disabled.deps,
      ),
      true,
    );
    assert.deepEqual(disabled.notices, [QUOTED_MEDIA_DISABLED]);
    assert.deepEqual(
      disabled.entries.map((e) => e.prompt),
      ["x"],
    );

    const failed = seam({ image: null });
    assert.equal(
      await handleQuotedMedia(inbound({ imageMessage: {} }), "x", failed.deps),
      true,
    );
    assert.deepEqual(failed.notices, [QUOTED_MEDIA_FAILED]);
    assert.deepEqual(
      failed.entries.map((e) => e.prompt),
      ["x"],
    );

    const failedDoc = seam({ document: null });
    assert.equal(
      await handleQuotedMedia(
        inbound({ documentMessage: {} }),
        "x",
        failedDoc.deps,
      ),
      true,
    );
    assert.deepEqual(failedDoc.notices, [QUOTED_MEDIA_FAILED]);
    assert.deepEqual(
      failedDoc.entries.map((e) => e.prompt),
      ["x"],
    );
  });

  test("a full queue cleans the image and notifies instead of losing it silently", async () => {
    const s = seam({ accept: false });
    assert.equal(
      await handleQuotedMedia(inbound({ imageMessage: {} }), "x", s.deps),
      true,
    );
    assert.deepEqual(s.cleaned, ["/tmp/quoted.png"]);
    assert.deepEqual(s.notices, [QUOTED_MEDIA_QUEUE_FULL]);
  });

  test("a quote with no media is left to the normal text path", async () => {
    const s = seam({});
    assert.equal(
      await handleQuotedMedia(
        inbound({ extAdHocCallMessage: {} }),
        "x",
        s.deps,
      ),
      false,
    );
    assert.deepEqual(s.notices, []);
  });
});

test("a no-caption notice-only quote never enqueues an empty prompt (#1227 review)", async () => {
  const s = seam({});
  assert.equal(
    await handleQuotedMedia(inbound({ audioMessage: {} }), "", s.deps),
    true,
  );
  assert.deepEqual(s.notices, [QUOTED_MEDIA_UNSUPPORTED]);
  assert.deepEqual(s.entries, []);
});

test("a full queue adds an explicit retry notice to a notice-only quote (#1227 round 2)", async () => {
  const s = seam({ accept: false });
  assert.equal(
    await handleQuotedMedia(inbound({ audioMessage: {} }), "why?", s.deps),
    true,
  );
  assert.deepEqual(s.notices, [
    QUOTED_MEDIA_UNSUPPORTED,
    QUOTED_MEDIA_QUEUE_FULL,
  ]);
  assert.deepEqual(
    s.entries.map((e) => e.prompt),
    ["why?"],
  );
});
