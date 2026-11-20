// Universal Terminal Clipboard utility using OSC 52 ANSI escape codes.
// Supports modern terminals (iTerm2, Alacritty, Kitty, WezTerm, VS Code, Windows Terminal).

// 64KB safe limit for OSC 52 payload across standard terminal emulators (#531)
export const MAX_CLIPBOARD_BYTES = 65536;
export const MAX_CLIPBOARD_CHARS = MAX_CLIPBOARD_BYTES; // backward compat export

/**
 * Slice a UTF-8 Buffer to at most `maxBytes` on a valid character boundary.
 */
export function truncateToCharBoundary(buf: Buffer, maxBytes: number): Buffer {
  if (buf.length <= maxBytes) return buf;
  let end = maxBytes;
  // Step back through continuation bytes (0x80..0xBF)
  while (end > 0 && (buf[end] & 0xc0) === 0x80) {
    end--;
  }
  if (end === 0) return Buffer.alloc(0);
  const lead = buf[end];
  let charLen = 1;
  if ((lead & 0xe0) === 0xc0) charLen = 2;
  else if ((lead & 0xf0) === 0xe0) charLen = 3;
  else if ((lead & 0xf8) === 0xf0) charLen = 4;
  else if ((lead & 0x80) === 0) charLen = 1;

  if (end + charLen <= maxBytes) {
    end += charLen;
  }
  return buf.subarray(0, end);
}

export function copyToClipboard(text: string): boolean {
  if (!text) return false;
  try {
    const rawBuf = Buffer.from(text, "utf-8");
    const safeBuf = truncateToCharBoundary(rawBuf, MAX_CLIPBOARD_BYTES);
    const base64 = safeBuf.toString("base64");
    // OSC 52 sequence: ESC ] 52 ; c ; <base64> BEL
    process.stdout.write(`\x1b]52;c;${base64}\x07`);
    return true;
  } catch {
    return false;
  }
}
