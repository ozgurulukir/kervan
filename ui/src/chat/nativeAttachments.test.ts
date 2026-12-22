import { describe, expect, it, vi } from "vitest";
import {
  canUseNativePicker,
  pickAttachmentsNative,
  pickedPayloadToFile,
  type NativePickerInvoke,
  type PickedAttachmentPayload,
} from "./nativeAttachments";

const pdfPayload: PickedAttachmentPayload = {
  name: "report.pdf",
  mediaType: "application/pdf",
  size: 4,
  base64: btoa("%PDF"),
};

describe("native attachment picker", () => {
  it("stays off in a plain browser and on with an injected invoke", () => {
    expect(canUseNativePicker()).toBe(false);
    expect(canUseNativePicker(async () => [])).toBe(true);
  });

  it("rebuilds a real File from the Rust base64 payload", async () => {
    const file = pickedPayloadToFile(pdfPayload);
    expect(file.name).toBe("report.pdf");
    expect(file.type).toBe("application/pdf");
    expect(file.size).toBe(4);
    const bytes = new Uint8Array(await file.arrayBuffer());
    expect(Array.from(bytes)).toEqual([0x25, 0x50, 0x44, 0x46]);
  });

  it("invokes pick_attachments with the kind and maps every payload", async () => {
    const invoke: NativePickerInvoke = vi.fn(async () => [pdfPayload]);
    const files = await pickAttachmentsNative("document", invoke);
    expect(invoke).toHaveBeenCalledWith("pick_attachments", {
      kind: "document",
    });
    expect(files).toHaveLength(1);
    expect(files[0]?.name).toBe("report.pdf");
  });

  it("treats a cancelled dialog and malformed results as no files", async () => {
    await expect(
      pickAttachmentsNative("image", async () => []),
    ).resolves.toEqual([]);
    await expect(
      pickAttachmentsNative("image", async () => null),
    ).resolves.toEqual([]);
  });

  it("propagates picker failures so the caller can surface them", async () => {
    await expect(
      pickAttachmentsNative("image", async () => {
        throw new Error("Cannot attach x because it cannot be read");
      }),
    ).rejects.toThrow("Cannot attach x");
  });
});
