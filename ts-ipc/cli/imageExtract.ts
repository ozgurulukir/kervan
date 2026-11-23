/**
 * Image content blocks arriving in tool_result payloads are saved to disk
 * and displayed inline (iTerm2 protocol). Module-level `turnPrefix` stub
 * preserved from the CLI entry (the nested-turn prefix lives inside main()).
 */

import { FG_CYAN, RESET } from "../colors.js";
import { saveBase64Image, displayIterm2Image } from "../images.js";

function turnPrefix(): string {
  return "";
}

/** Extract image content blocks from a tool_result output, save & display them.
 *  Returns the number of images found. */
export function extractAndSaveImages(output: unknown): number {
  if (typeof output !== "object" || output === null) return 0;
  const o = output as Record<string, unknown>;

  let count = 0;

  // Case 1: Top-level image (ImageGenTool format)
  // { type: "image", source: { type: "base64", media_type: "...", data: "..." } }
  if (o.type === "image" && typeof o.source === "object" && o.source !== null) {
    const src = o.source as Record<string, unknown>;
    if (
      src.type === "base64" &&
      typeof src.data === "string" &&
      (src.data as string).length > 100
    ) {
      const mediaType =
        typeof src.media_type === "string" ? src.media_type : "image/png";
      const filePath = saveBase64Image(src.data as string, mediaType);
      count++;
      const prompt =
        typeof o.prompt === "string"
          ? ` (${(o.prompt as string).slice(0, 50)})`
          : "";
      console.log(
        `${turnPrefix()}  📷 Image saved: ${FG_CYAN}${filePath}${RESET}${prompt}`,
      );
      displayIterm2Image(filePath);
      return count;
    }
  }

  // Case 2: Top-level MCP image { type: "image", data: "base64...", mimeType: "..." }
  if (
    o.type === "image" &&
    typeof o.data === "string" &&
    (o.data as string).length > 100
  ) {
    const mediaType = typeof o.mimeType === "string" ? o.mimeType : "image/png";
    const filePath = saveBase64Image(o.data as string, mediaType);
    count++;
    console.log(
      `${turnPrefix()}  📷 Image saved: ${FG_CYAN}${filePath}${RESET}`,
    );
    displayIterm2Image(filePath);
    return count;
  }

  // Case 3: Content array format (MCP/Anthropic)
  // { content: [{ type: "image", source: { type: "base64", data: "..." } }] }
  const contentArrays: unknown[][] = [];
  if (Array.isArray(o.content)) contentArrays.push(o.content);
  if (Array.isArray(output)) contentArrays.push(output as unknown[]);

  for (const arr of contentArrays) {
    for (const block of arr) {
      if (typeof block !== "object" || block === null) continue;
      const b = block as Record<string, unknown>;
      if (b.type !== "image") continue;

      // Anthropic format: source.data
      const src = b.source as Record<string, unknown> | undefined;
      if (src && src.type === "base64" && typeof src.data === "string") {
        const mediaType =
          typeof src.media_type === "string" ? src.media_type : "image/png";
        const filePath = saveBase64Image(src.data as string, mediaType);
        count++;
        console.log(
          `${turnPrefix()}  📷 Image saved: ${FG_CYAN}${filePath}${RESET}`,
        );
        displayIterm2Image(filePath);
        continue;
      }

      // MCP format: data at top level of block
      if (typeof b.data === "string" && (b.data as string).length > 100) {
        const mediaType =
          typeof b.mimeType === "string"
            ? b.mimeType
            : typeof b.media_type === "string"
              ? b.media_type
              : "image/png";
        const filePath = saveBase64Image(b.data as string, mediaType);
        count++;
        console.log(
          `${turnPrefix()}  📷 Image saved: ${FG_CYAN}${filePath}${RESET}`,
        );
        displayIterm2Image(filePath);
      }
    }
  }
  return count;
}
