import * as fs from "fs";
import * as path from "path";

export const IMAGE_DIR = "/tmp/baoclaw-images";

/** Ensure the image output directory exists */
export function ensureImageDir(): void {
  if (!fs.existsSync(IMAGE_DIR)) {
    fs.mkdirSync(IMAGE_DIR, { recursive: true });
  }
}

// mediaType arrives from model/API output; only these extensions may appear in
// a generated filename, so a crafted value cannot smuggle path separators past
// the IMAGE_DIR join.
const IMAGE_EXTS = new Set(["png", "jpg", "gif", "webp"]);

export function imageFileExt(mediaType: string): string {
  const ext = (mediaType.split("/")[1] || "").toLowerCase();
  const normalized = ext === "jpeg" ? "jpg" : ext;
  return IMAGE_EXTS.has(normalized) ? normalized : "png";
}

/** Save a base64-encoded image to /tmp/baoclaw-images/ and return the file path */
export function saveBase64Image(base64Data: string, mediaType: string): string {
  ensureImageDir();
  const ext = imageFileExt(mediaType);
  const fileName = `baoclaw-${Math.floor(Date.now() / 1000)}.${ext}`;
  const root = path.resolve(IMAGE_DIR);
  const filePath = path.resolve(root, fileName);
  if (!filePath.startsWith(root + path.sep)) {
    throw new Error("Refusing to write outside the image directory");
  }
  const buffer = Buffer.from(base64Data, "base64");
  fs.writeFileSync(filePath, buffer);
  return filePath;
}

const DISPLAY_IMAGE_EXTS = new Set(["png", "jpg", "jpeg", "gif", "webp"]);

/** Display an image inline using iTerm2 Inline Image Protocol (if supported) */
export function displayIterm2Image(filePath: string): void {
  if (process.env.TERM_PROGRAM !== "iTerm.app") return;
  const ext = path.extname(filePath).toLowerCase().slice(1);
  if (!DISPLAY_IMAGE_EXTS.has(ext)) return;
  try {
    const data = fs.readFileSync(filePath);
    const base64 = data.toString("base64");
    const name = path.basename(filePath);
    process.stdout.write(
      `\x1b]1337;File=inline=1;name=${name}:size=${data.length}:${base64}\x07\n`,
    );
  } catch {
    // Silently ignore if iTerm2 display fails
  }
}
