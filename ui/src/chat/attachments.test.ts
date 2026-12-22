import { describe, expect, it } from "vitest";
import {
  MAX_DOC_SIZE,
  buildAttachments,
  classifyFile,
  createAttachmentStore,
  formatFileSize,
  getDocMediaType,
  refusalNoticeText,
} from "./attachments";

describe("attachments helpers", () => {
  it("classifies media types and enforces the 10 MB document cap", () => {
    expect(getDocMediaType({ type: "application/pdf", name: "a" })).toBe(
      "application/pdf",
    );
    expect(getDocMediaType({ type: "", name: "A.DOCX" })).toBe(
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    );
    expect(getDocMediaType({ type: "text/plain", name: "a.txt" })).toBeNull();
    expect(classifyFile({ name: "a.png", type: "image/png", size: 5 })).toEqual(
      {
        ok: true,
        kind: "image",
        mediaType: "image/png",
      },
    );
    expect(
      classifyFile({
        name: "a.pdf",
        type: "application/pdf",
        size: MAX_DOC_SIZE + 1,
      }),
    ).toEqual({ ok: false, reason: "size" });
    expect(
      classifyFile({ name: "a.txt", type: "text/plain", size: 1 }),
    ).toEqual({
      ok: false,
      reason: "type",
    });
    expect(formatFileSize(512)).toBe("512 B");
    expect(formatFileSize(2048)).toBe("2.0 KB");
    expect(formatFileSize(2 * 1024 * 1024)).toBe("2.0 MB");
  });

  it("builds base64 payloads and one batch refusal notice", () => {
    expect(buildAttachments([], [])).toBeUndefined();
    const payload = buildAttachments(
      [
        {
          file: { name: "a.png", type: "image/png", size: 1 },
          dataUrl: "data:image/png;base64,AAA",
          mediaType: "image/png",
          base64: "AAA",
        },
      ],
      [
        {
          file: { name: "d.pdf", type: "application/pdf", size: 1 },
          mediaType: "application/pdf",
          base64: "BBB",
        },
      ],
    );
    expect(payload).toEqual([
      {
        type: "image",
        source: { type: "base64", media_type: "image/png", data: "AAA" },
      },
      {
        type: "document",
        source: { type: "base64", media_type: "application/pdf", data: "BBB" },
      },
    ]);
    const notice = refusalNoticeText([
      { name: "big.pdf", size: MAX_DOC_SIZE + 1, reason: "size" },
      { name: "a.exe", size: 10, reason: "type" },
    ]);
    expect(notice).toContain("big.pdf is too large");
    expect(notice).toContain("a.exe has an unsupported type");
  });

  it("stages accepted files, refuses the rest once, and notifies pending changes", async () => {
    const pending: boolean[] = [];
    const store = createAttachmentStore({
      readImage: async () => "data:image/png;base64,QUJD",
      readBase64: async () => "REVG",
      onPendingChange: (value) => pending.push(value),
    });
    const result = await store.addFiles([
      { name: "pic.png", type: "image/png", size: 3 },
      { name: "doc.docx", type: "", size: 3 },
      { name: "bad.txt", type: "text/plain", size: 3 },
      { name: "huge.pdf", type: "application/pdf", size: MAX_DOC_SIZE + 1 },
    ]);
    expect(result.staged).toBe(true);
    expect(result.refused).toHaveLength(2);
    expect(store.images()).toHaveLength(1);
    expect(store.documents()).toHaveLength(1);
    expect(store.notice()).toContain("Some files were not attached");
    expect(store.buildAttachments()).toHaveLength(2);
    expect(pending.at(-1)).toBe(true);
    store.removeImage(0);
    store.removeDocument(0);
    expect(store.images()).toHaveLength(0);
    expect(pending.at(-1)).toBe(false);
    store.clear();
    expect(store.notice()).toBeNull();
  });

  it("surfaces picker failures through showNotice until dismissed", () => {
    const store = createAttachmentStore({
      readImage: async () => "data:image/png;base64,QUJD",
      readBase64: async () => "REVG",
    });
    store.showNotice("Cannot attach x because it cannot be read");
    expect(store.notice()).toBe("Cannot attach x because it cannot be read");
    store.dismissNotice();
    expect(store.notice()).toBeNull();
  });
});
