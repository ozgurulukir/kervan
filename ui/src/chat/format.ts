/** Text formatting helpers; every value rendered through these is plain text. */
export function escapeHtml(value: unknown): string {
  return String(value ?? "")
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** Tokens are untrusted: coerce to a finite integer before display (#1200). */
export function tokenCountLabel(value: unknown): string {
  const number = Math.floor(Number(value));
  return Number.isFinite(number) ? Math.max(0, number).toLocaleString() : "0";
}

export function fmtTok(value: unknown): string {
  const number = Number(value);
  if (!Number.isFinite(number)) return "0";
  return number >= 1000 ? (number / 1000).toFixed(1) + "k" : String(number);
}
