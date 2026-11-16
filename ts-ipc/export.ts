/**
 * Kervan conversation export module — formats transcript entries returned by
 * the talkTail RPC into Markdown and PDF.
 * Kept consistent with kervan-core/src/engine/export.rs.
 */

import fs from "fs";
import os from "os";
import path from "path";
import PDFDocument from "pdfkit";

export interface TranscriptEntry {
  role: "user" | "assistant";
  text: string;
  timestamp?: string;
  tools?: { name: string; detail?: string }[];
}

export interface ExportOptions {
  sessionId?: string;
  format?: "markdown" | "pdf";
  includeToolCalls?: boolean;
}

/**
 * Format a list of transcript entries into a Markdown document.
 *
 * Output follows the design spec format:
 * - Title and session metadata
 * - Each message as a section with timestamp
 * - Tool calls listed under assistant messages
 */
export function formatTranscriptToMarkdown(
  entries: TranscriptEntry[],
  options?: ExportOptions,
): string {
  const exportTime = new Date().toLocaleString("sv-SE").replace("T", " ");
  const sessionId = options?.sessionId ?? "Unknown";
  const includeToolCalls = options?.includeToolCalls ?? true;

  let md = "";

  // Header
  md += "# Kervan Conversation Export\n";
  md += `**Session**: ${sessionId}\n`;
  md += `**Time**: ${exportTime}\n`;
  md += `**Messages**: ${entries.length}\n`;
  md += "\n---\n\n";

  for (const entry of entries) {
    const ts = entry.timestamp ?? "";

    if (entry.role === "user") {
      md += `## User (${ts})\n`;
      md += entry.text;
      md += "\n";
    } else {
      md += `## Assistant (${ts})\n`;
      md += entry.text;
      md += "\n";

      // Render tool calls if present and enabled
      if (includeToolCalls && entry.tools && entry.tools.length > 0) {
        md += "\n### Tool Call\n";
        for (const tool of entry.tools) {
          const detail = tool.detail ? `: ${tool.detail}` : "";
          md += `- ⚡ ${tool.name}${detail}\n`;
        }
      }
    }

    md += "\n---\n\n";
  }

  return md;
}

/**
 * Generate a default export filename with current date.
 */
export function defaultExportFilename(
  format: "markdown" | "pdf" = "markdown",
): string {
  const now = new Date();
  const pad = (n: number) => n.toString().padStart(2, "0");
  const date = `${now.getFullYear()}${pad(now.getMonth() + 1)}${pad(now.getDate())}-${pad(now.getHours())}${pad(now.getMinutes())}${pad(now.getSeconds())}`;
  const ext = format === "pdf" ? "pdf" : "md";
  return `kervan-export-${date}.${ext}`;
}

/**
 * Run an export upload inside a fresh private temp directory.
 *
 * Writing transcripts under a predictable name directly in os.tmpdir() lets a
 * co-resident user pre-create or symlink the path and read the file during
 * the upload window. A per-export mkdtemp directory is unpredictable
 * (O_EXCL-created) and owned by us; the whole directory is removed in the
 * finally block, even when the write or the upload fails. Write files inside
 * with `{ mode: 0o600 }` so the transcript is never world-readable.
 */
export async function withPrivateExportDir<T>(
  fn: (dir: string) => Promise<T>,
): Promise<T> {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-export-"));
  try {
    return await fn(dir);
  } finally {
    try {
      fs.rmSync(dir, { recursive: true, force: true });
    } catch {
      // Nothing sensible to do if cleanup fails — never mask the export error.
    }
  }
}

function cleanMarkdownFormatting(text: string): string {
  return text
    .replace(/\*\*(.*?)\*\*/g, "$1")
    .replace(/\*(.*?)\*/g, "$1")
    .replace(/`(.*?)`/g, "$1");
}

function tryApplyFont(doc: InstanceType<typeof PDFDocument>): boolean {
  const candidateFonts = [
    "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
    "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
    "/usr/share/fonts/truetype/droid/DroidSansFallback.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/arphic/gkai00mp.ttf",
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/STHeiti Light.ttc",
    "C:\\Windows\\Fonts\\msyh.ttc",
    "C:\\Windows\\Fonts\\simhei.ttf",
    "C:\\Windows\\Fonts\\simsun.ttc",
    // Non-CJK Unicode fallbacks (Latin-Extended for Turkish etc.) — only
    // reached when no CJK font exists, so CJK coverage keeps priority.
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
    "/usr/share/fonts/truetype/freefont/FreeSans.ttf",
  ];

  for (const fontPath of candidateFonts) {
    if (fs.existsSync(fontPath)) {
      try {
        doc.font(fontPath);
        return true;
      } catch {
        // Try next font candidate
      }
    }
  }

  console.warn(
    "[kervan-export] Warning: No CJK or Unicode fallback font found on system; PDF text rendering may omit non-Latin characters.",
  );
  return false;
}

/**
 * Convert Markdown content to a PDF buffer using PDFKit.
 */
export async function markdownToPdf(markdown: string): Promise<Buffer> {
  return new Promise((resolve, reject) => {
    const doc = new PDFDocument({
      margin: 50,
      size: "A4",
      info: {
        Title: "Kervan Export",
        Creator: "Kervan",
      },
    });

    const chunks: Buffer[] = [];
    doc.on("data", (chunk: Buffer) => chunks.push(chunk));
    doc.on("end", () => resolve(Buffer.concat(chunks)));
    doc.on("error", (err: Error) => reject(err));

    tryApplyFont(doc);

    const lines = markdown.split(/\r?\n/);
    let inCodeBlock = false;
    let codeBuffer: string[] = [];

    // Emit buffered code-block lines and reset the buffer. Also called after
    // the loop so an unterminated ``` fence cannot silently drop its content.
    const flushCodeBuffer = () => {
      if (codeBuffer.length === 0) return;
      doc.moveDown(0.3);
      doc.fontSize(9).fillColor("#333333").text(codeBuffer.join("\n"), {
        indent: 10,
        lineGap: 2,
      });
      doc.fillColor("#000000").fontSize(10);
      doc.moveDown(0.3);
      codeBuffer = [];
    };

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];

      if (line.trim().startsWith("```")) {
        if (inCodeBlock) {
          inCodeBlock = false;
          flushCodeBuffer();
        } else {
          inCodeBlock = true;
          codeBuffer = [];
        }
        continue;
      }

      if (inCodeBlock) {
        codeBuffer.push(line);
        continue;
      }

      if (line.trim() === "---" || line.trim() === "***") {
        doc.moveDown(0.5);
        const y = doc.y;
        doc
          .moveTo(50, y)
          .lineTo(doc.page.width - 50, y)
          .strokeColor("#cccccc")
          .lineWidth(0.8)
          .stroke();
        doc.strokeColor("#000000").lineWidth(1);
        doc.moveDown(0.5);
        continue;
      }

      if (line.startsWith("# ")) {
        doc.moveDown(0.5);
        doc
          .fontSize(18)
          .fillColor("#111111")
          .text(cleanMarkdownFormatting(line.slice(2)));
        doc.moveDown(0.5);
        doc.fontSize(10).fillColor("#000000");
        continue;
      }

      if (line.startsWith("## ")) {
        doc.moveDown(0.5);
        doc
          .fontSize(14)
          .fillColor("#1a5fb4")
          .text(cleanMarkdownFormatting(line.slice(3)));
        doc.moveDown(0.3);
        doc.fontSize(10).fillColor("#000000");
        continue;
      }

      if (line.startsWith("### ")) {
        doc.moveDown(0.4);
        doc
          .fontSize(12)
          .fillColor("#2e3440")
          .text(cleanMarkdownFormatting(line.slice(4)));
        doc.moveDown(0.2);
        doc.fontSize(10).fillColor("#000000");
        continue;
      }

      if (line.trim().startsWith("- ") || line.trim().startsWith("* ")) {
        const itemText = line.trim().slice(2);
        doc
          .fontSize(10)
          .fillColor("#222222")
          .text(`• ${cleanMarkdownFormatting(itemText)}`, {
            indent: 15,
            lineGap: 2,
          });
        continue;
      }

      if (line.trim() === "") {
        doc.moveDown(0.3);
        continue;
      }

      const cleanLine = cleanMarkdownFormatting(line);
      doc.fontSize(10).fillColor("#222222").text(cleanLine, {
        lineGap: 3,
      });
    }

    if (inCodeBlock) flushCodeBuffer();

    doc.end();
  });
}
