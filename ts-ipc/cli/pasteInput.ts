/**
 * Paste detection for the REPL: readline emits one "line" event per line,
 * so lines arriving within 50ms of each other are accumulated into a single
 * input. Large pastes (>=5 lines or >=2KB) get a summary header and an
 * instruction prompt on the main readline before submission.
 */

import * as readline from "readline";
import { DIM, FG_CYAN, FG_YELLOW, RESET } from "../colors.js";

export function attachPasteHandler(
  rl: readline.Interface,
  handleInput: (input: string) => Promise<void>,
): void {
  // Paste detection: accumulate lines arriving within 50ms into a single input
  let pasteBuffer: string[] = [];
  let pasteTimer: ReturnType<typeof setTimeout> | null = null;

  rl.on("line", (line: string) => {
    pasteBuffer.push(line);
    if (pasteTimer) clearTimeout(pasteTimer);
    pasteTimer = setTimeout(async () => {
      // Flush any remaining text the user is still editing on the readline prompt line.
      // When pasting multi-line content, the last line often stays in readline's
      // internal buffer without triggering a 'line' event (no trailing \n).
      const pendingLine = (rl as any).line;
      if (typeof pendingLine === "string" && pendingLine.length > 0) {
        pasteBuffer.push(pendingLine);
        // Clear readline's internal buffer and refresh the prompt line
        (rl as any).line = "";
        (rl as any).cursor = 0;
        readline.moveCursor(process.stdout, 0, 0);
        readline.clearLine(process.stdout, 0);
      }

      const lines = pasteBuffer;
      pasteBuffer = [];
      pasteTimer = null;

      // If single line, process normally
      if (lines.length === 1) {
        const input = lines[0].trim();
        if (!input) {
          rl.prompt();
          return;
        }
        // Clear readline's native echo to avoid double-display
        readline.moveCursor(process.stdout, 0, -1);
        readline.clearLine(process.stdout, 0);
        process.stdout.write("\r");
        await handleInput(input);
        return;
      }

      // Multi-line paste — clear readline's native echo of the first line to avoid
      // double-display (readline already echoed it, and handleLine will print "You …" again)
      readline.moveCursor(process.stdout, 0, -(lines.length > 1 ? 1 : 0));
      for (let i = 0; i < lines.length; i++) {
        readline.clearLine(process.stdout, 0);
        readline.moveCursor(process.stdout, 0, -1);
      }
      readline.moveCursor(process.stdout, 0, 1);
      process.stdout.write("\r");

      const combined = lines.join("\n").trim();
      if (!combined) {
        rl.prompt();
        return;
      }

      // ── Threshold for summarizing paste (≥5 lines or ≥2KB) ──
      const PASTE_LINE_THRESHOLD = 5;
      const PASTE_SIZE_THRESHOLD = 2048;

      if (
        lines.length >= PASTE_LINE_THRESHOLD ||
        combined.length >= PASTE_SIZE_THRESHOLD
      ) {
        const totalLines = lines.length;
        const totalBytes = Buffer.byteLength(combined, "utf-8");
        const sizeStr =
          totalBytes >= 1024
            ? `${(totalBytes / 1024).toFixed(1)}KB`
            : `${totalBytes}B`;

        // Detect content type for better summary
        const firstLine = lines[0].trim();
        let contentType = "text";
        if (firstLine.startsWith("{") || firstLine.startsWith("["))
          contentType = "JSON";
        else if (
          firstLine.startsWith("<") ||
          firstLine.startsWith("<?xml") ||
          firstLine.startsWith("<!DOCTYPE")
        )
          contentType = "XML/HTML";
        else if (
          firstLine.startsWith("#!") ||
          firstLine.startsWith("import ") ||
          firstLine.startsWith("use ") ||
          firstLine.startsWith("fn ") ||
          firstLine.startsWith("function ") ||
          firstLine.startsWith("const ") ||
          firstLine.startsWith("pub ")
        )
          contentType = "code";
        else if (
          firstLine.startsWith("diff --git") ||
          firstLine.startsWith("---") ||
          firstLine.startsWith("+++")
        )
          contentType = "git diff";
        else if (
          firstLine.startsWith("commit ") ||
          firstLine.startsWith("Author:")
        )
          contentType = "git log";
        else if (
          lines.some(
            (l) =>
              l.trim().startsWith("error") ||
              l.trim().startsWith("Error") ||
              l.trim().startsWith("panic"),
          )
        )
          contentType = "error log";
        else if (lines.some((l) => /^\s*\d{4}-\d{2}-\d{2}/.test(l.trim())))
          contentType = "log";

        const head = lines.slice(0, 2).join("\n");
        const tail = lines.slice(-1).join("\n");
        const headPreview = head.length > 80 ? head.slice(0, 80) + "…" : head;
        const tailPreview =
          totalLines > 3 && tail.length > 60
            ? "…\n" + tail.slice(0, 60) + "…"
            : "";

        // Show paste summary
        console.log("");
        console.log(
          `  ${FG_YELLOW}📋 Pasted ${totalLines} lines (${sizeStr}) of ${contentType}${RESET}`,
        );
        if (headPreview) console.log(`  ${DIM}${headPreview}${RESET}`);
        if (tailPreview) console.log(`  ${DIM}${tailPreview}${RESET}`);
        console.log(
          `  ${DIM}─── Enter additional instructions (or press Enter to send as-is) ───${RESET}`,
        );

        // Ask for additional instructions on the main readline: a second
        // interface on the same stdin (even with rl.pause()) leaks every line
        // into the REPL's line handler, submitting it as a separate message.
        const extraInput: string = await new Promise((resolve) => {
          rl.question(`  ${FG_CYAN}➤${RESET} `, (answer: string) => {
            resolve(answer.trim());
          });
        });

        // Build final message: summary header + full content + extra instructions
        let finalMessage = `[User pasted ${totalLines} lines (${sizeStr}) of ${contentType}]\n\n${combined}`;
        if (extraInput) {
          finalMessage += `\n\n[User's additional instruction: ${extraInput}]`;
          console.log(
            `  ${DIM}✓ Appended instruction: "${extraInput.slice(0, 80)}${extraInput.length > 80 ? "…" : ""}"${RESET}`,
          );
        } else {
          console.log(`  ${DIM}✓ Sending paste content as-is${RESET}`);
        }
        console.log("");
        await handleInput(finalMessage);
      } else {
        // Short paste: just join and send
        await handleInput(combined);
      }
    }, 50);
  });
}
