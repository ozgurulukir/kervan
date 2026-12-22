import type { WireFrame } from "./types";

const decoder = new TextDecoder();

/** Decode one WebSocket text/binary payload into a typed frame envelope. */
export function parseWireFrame(data: unknown): WireFrame | null {
  let text: string;
  if (typeof data === "string") {
    text = data;
  } else if (data instanceof ArrayBuffer) {
    text = decoder.decode(data);
  } else if (ArrayBuffer.isView(data)) {
    text = decoder.decode(data);
  } else {
    return null;
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(text);
  } catch {
    return null;
  }
  if (
    !parsed ||
    typeof parsed !== "object" ||
    Array.isArray(parsed) ||
    typeof (parsed as { type?: unknown }).type !== "string"
  ) {
    return null;
  }
  return parsed as WireFrame;
}
