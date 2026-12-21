/**
 * Native OS attachment picker for the desktop shell (#1240 Wave 6).
 *
 * In the Tauri webview the attach buttons open the OS file dialog through
 * the Rust-side `pick_attachments` command (no dialog/fs capability is
 * granted to JS). The command returns picked files as base64 payloads;
 * here they become real `File`s so they flow through the exact same
 * classification, refusal notices, and staging as the web `<input>` flow.
 * Browsers keep the in-page picker — `isTauriRuntime()` is the only gate.
 */
import { isTauriRuntime } from "../transport/createTransport";

export type AttachmentKind = "image" | "document";

/** Wire shape of one `pick_attachments` result (see `attachment.rs`). */
export interface PickedAttachmentPayload {
  name: string;
  mediaType: string;
  size: number;
  base64: string;
}

export type NativePickerInvoke = (
  command: string,
  args?: Record<string, unknown>,
) => Promise<unknown>;

async function defaultInvoke(
  command: string,
  args?: Record<string, unknown>,
): Promise<unknown> {
  const core = await import("@tauri-apps/api/core");
  return core.invoke(command, args);
}

/** True when attach buttons should use the native dialog instead of `<input>`. */
export function canUseNativePicker(invoke?: NativePickerInvoke): boolean {
  return invoke !== undefined || isTauriRuntime();
}

export function pickedPayloadToFile(payload: PickedAttachmentPayload): File {
  const binary = atob(payload.base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new File([bytes], payload.name, { type: payload.mediaType });
}

/**
 * Open the native picker for `kind` and return the picked files. Cancelling
 * the dialog (or an empty result) yields `[]`. Read/dialog failures throw —
 * the caller surfaces them through the attachment store's notice.
 */
export async function pickAttachmentsNative(
  kind: AttachmentKind,
  invoke: NativePickerInvoke = defaultInvoke,
): Promise<File[]> {
  const raw = await invoke("pick_attachments", { kind });
  if (!Array.isArray(raw)) return [];
  return raw.map((entry) =>
    pickedPayloadToFile(entry as PickedAttachmentPayload),
  );
}
