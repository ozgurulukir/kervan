/** Attachments queue migrated from `attachments.js` (#726, #1083, #1089). */
import { createSignal } from "solid-js";
import {
  fileExtension,
  frameTextAttachment,
  getTextMediaType,
  MAX_TEXT_SIZE,
} from "./textAttachments";

export const MAX_DOC_SIZE = 10 * 1024 * 1024;

export interface ChatFile {
  name: string;
  type: string;
  size: number;
}

export const ALLOWED_DOC_TYPES: Readonly<Record<string, string>> = {
  "application/pdf": "application/pdf",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
};

export interface PendingImage {
  file: ChatFile;
  dataUrl: string;
  mediaType: string;
  base64: string;
}

export interface PendingDocument {
  file: ChatFile;
  mediaType: string;
  base64: string;
}

export interface PendingText {
  file: ChatFile;
  mediaType: string;
  text: string;
}

export type StagedAttachment =
  | {
      type: "image" | "document";
      source: { type: "base64"; media_type: string; data: string };
    }
  | { type: "text"; text: string };

export interface RefusedFile {
  name: string;
  size: number;
  reason: "type" | "size";
  limitBytes?: number;
}

export function getDocMediaType(
  file: Pick<ChatFile, "type" | "name">,
): string | null {
  if (file.type && ALLOWED_DOC_TYPES[file.type])
    return ALLOWED_DOC_TYPES[file.type] ?? null;
  const ext = fileExtension(file.name);
  if (ext === "pdf") return "application/pdf";
  if (ext === "docx")
    return "application/vnd.openxmlformats-officedocument.wordprocessingml.document";
  return null;
}

export function formatFileSize(bytes: number): string {
  if (bytes < 1024) return bytes + " B";
  if (bytes < 1024 * 1024) return (bytes / 1024).toFixed(1) + " KB";
  return (bytes / (1024 * 1024)).toFixed(1) + " MB";
}

export function classifyFile(
  file: ChatFile,
):
  | { ok: true; kind: "image" | "document" | "text"; mediaType: string }
  | { ok: false; reason: "type" }
  | { ok: false; reason: "size"; limitBytes: number } {
  if (String(file.type || "").startsWith("image/"))
    return { ok: true, kind: "image", mediaType: file.type };
  const mediaType = getDocMediaType(file);
  if (mediaType) {
    if (file.size > MAX_DOC_SIZE)
      return { ok: false, reason: "size", limitBytes: MAX_DOC_SIZE };
    return { ok: true, kind: "document", mediaType };
  }
  const textMediaType = getTextMediaType(file);
  if (textMediaType) {
    if (file.size > MAX_TEXT_SIZE)
      return { ok: false, reason: "size", limitBytes: MAX_TEXT_SIZE };
    return { ok: true, kind: "text", mediaType: textMediaType };
  }
  return { ok: false, reason: "type" };
}

export function buildAttachments(
  images: readonly PendingImage[],
  documents: readonly PendingDocument[],
  texts: readonly PendingText[] = [],
): StagedAttachment[] | undefined {
  const attachments: StagedAttachment[] = [];
  for (const img of images) {
    attachments.push({
      type: "image",
      source: {
        type: "base64",
        media_type: img.mediaType,
        data: img.base64,
      },
    });
  }
  for (const doc of documents) {
    attachments.push({
      type: "document",
      source: {
        type: "base64",
        media_type: doc.mediaType,
        data: doc.base64,
      },
    });
  }
  for (const text of texts) {
    attachments.push({
      type: "text",
      text: frameTextAttachment(text.file.name, text.text),
    });
  }
  return attachments.length ? attachments : undefined;
}

export function refusalNoticeText(refused: readonly RefusedFile[]): string {
  const lines = refused.map((entry) =>
    entry.reason === "size"
      ? entry.name +
        " is too large (" +
        formatFileSize(entry.size) +
        ") \u2014 the limit is " +
        formatFileSize(entry.limitBytes ?? MAX_DOC_SIZE)
      : entry.name + " has an unsupported type",
  );
  return (
    "Some files were not attached:\n" +
    lines.join("\n") +
    "\nOnly images, PDF and DOCX up to 10 MB, and text files up to 1 MB are accepted."
  );
}

export function readFileAsDataUrl(file: ChatFile): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = (event) =>
      resolve(String((event.target as { result?: unknown })?.result ?? ""));
    reader.onerror = () => reject(new Error("Cannot read file " + file.name));
    reader.readAsDataURL(file as unknown as Blob);
  });
}

export function readFileAsBase64(file: ChatFile): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = (event) => {
      const bytes = new Uint8Array(
        (event.target as { result?: ArrayBuffer }).result ?? new ArrayBuffer(0),
      );
      let binary = "";
      for (let i = 0; i < bytes.length; i++)
        binary += String.fromCharCode(bytes[i] ?? 0);
      resolve(btoa(binary));
    };
    reader.onerror = () => reject(new Error("Cannot read file " + file.name));
    reader.readAsArrayBuffer(file as unknown as Blob);
  });
}

export function readFileAsText(file: ChatFile): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = (event) =>
      resolve(String((event.target as { result?: unknown })?.result ?? ""));
    reader.onerror = () => reject(new Error("Cannot read file " + file.name));
    reader.readAsText(file as unknown as Blob, "utf-8");
  });
}

export interface AttachmentStoreDeps {
  readImage?: (file: ChatFile) => Promise<string>;
  readBase64?: (file: ChatFile) => Promise<string>;
  readText?: (file: ChatFile) => Promise<string>;
  onPendingChange?: (hasPending: boolean) => void;
}

export function createAttachmentStore(deps: AttachmentStoreDeps = {}) {
  const [images, setImages] = createSignal<PendingImage[]>([]);
  const [documents, setDocuments] = createSignal<PendingDocument[]>([]);
  const [texts, setTexts] = createSignal<PendingText[]>([]);
  const [notice, setNotice] = createSignal<string | null>(null);
  const readImage = deps.readImage ?? readFileAsDataUrl;
  const readBase64 = deps.readBase64 ?? readFileAsBase64;
  const readText = deps.readText ?? readFileAsText;
  const notify = () => {
    deps.onPendingChange?.(
      images().length > 0 || documents().length > 0 || texts().length > 0,
    );
  };

  const addFiles = async (
    files: Iterable<ChatFile>,
  ): Promise<{ staged: boolean; refused: RefusedFile[] }> => {
    const refused: RefusedFile[] = [];
    let staged = false;
    for (const file of Array.from(files)) {
      const classified = classifyFile(file);
      if (!classified.ok) {
        refused.push({
          name: file.name,
          size: file.size,
          reason: classified.reason,
          ...(classified.reason === "size"
            ? { limitBytes: classified.limitBytes }
            : {}),
        });
        continue;
      }
      staged = true;
      try {
        if (classified.kind === "image") {
          const dataUrl = await readImage(file);
          const base64 = dataUrl.split(",")[1] ?? "";
          setImages((list) => [
            ...list,
            { file, dataUrl, mediaType: classified.mediaType, base64 },
          ]);
        } else if (classified.kind === "text") {
          const text = await readText(file);
          setTexts((list) => [
            ...list,
            { file, mediaType: classified.mediaType, text },
          ]);
        } else {
          const base64 = await readBase64(file);
          setDocuments((list) => [
            ...list,
            { file, mediaType: classified.mediaType, base64 },
          ]);
        }
        notify();
      } catch {
        refused.push({ name: file.name, size: file.size, reason: "type" });
      }
    }
    setNotice(refused.length ? refusalNoticeText(refused) : null);
    return { staged, refused };
  };

  const removeImage = (index: number) => {
    setImages((list) => list.filter((_, i) => i !== index));
    notify();
  };
  const removeDocument = (index: number) => {
    setDocuments((list) => list.filter((_, i) => i !== index));
    notify();
  };
  const removeText = (index: number) => {
    setTexts((list) => list.filter((_, i) => i !== index));
    notify();
  };
  const clear = () => {
    setImages([]);
    setDocuments([]);
    setTexts([]);
    setNotice(null);
    notify();
  };

  return {
    images,
    documents,
    texts,
    notice,
    dismissNotice: () => setNotice(null),
    // Picker-level failures (native dialog/read errors) surface through the
    // same notice slot as classification refusals.
    showNotice: (text: string) => setNotice(text),
    addFiles,
    removeImage,
    removeDocument,
    removeText,
    clear,
    buildAttachments: () => buildAttachments(images(), documents(), texts()),
  };
}
