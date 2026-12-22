/** Media handling for WhatsApp Gateway. */
import * as fs from "fs";
import * as path from "path";
import { createLogger } from "kervan-ipc/logger";

const logger = createLogger("whatsapp");
import * as os from "os";
import * as crypto from "crypto";
import { IpcClient, DEFAULT_WHATSAPP_CONFIG } from "kervan-ipc";
import type { IpcMethodMap } from "kervan-ipc";

export interface MediaFile {
  path: string;
  mimeType: string;
  fileName: string;
  size: number;
}

/** docUpload 返回的附件块：base64 PDF 文档块或 DOCX 提取文本块（DocUploadResult）。 */
type DocUploadAttachment = IpcMethodMap["docUpload"]["result"]["attachment"];

const IMAGE_EXTENSIONS = [".png", ".jpg", ".jpeg", ".webp", ".gif"];

export type MediaStreamDownloader = (
  msg: any,
) => Promise<AsyncIterable<Uint8Array> & { destroy?: (err?: Error) => void }>;

/** Parse a Baileys/protobuf `fileLength` value (number, bigint, string, or Long) safely. */
export function parseMediaFileLength(raw: unknown): number | null {
  if (raw == null) return null;
  if (typeof raw === "number") {
    return Number.isSafeInteger(raw) && raw >= 0 ? raw : null;
  }
  if (typeof raw === "bigint") {
    if (raw < 0n || raw > BigInt(Number.MAX_SAFE_INTEGER)) return null;
    return Number(raw);
  }
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!/^\d+$/.test(trimmed)) return null;
    const n = Number(trimmed);
    return Number.isSafeInteger(n) ? n : null;
  }
  if (typeof raw === "object") {
    const obj = raw as Record<string, unknown>;
    if (typeof obj.toNumber === "function") {
      let n: number;
      try {
        n = (obj.toNumber as () => number)();
      } catch {
        return null;
      }
      return Number.isSafeInteger(n) && n >= 0 ? n : null;
    }
    if (typeof obj.low === "number" && typeof obj.high === "number") {
      if (!Number.isInteger(obj.low) || !Number.isInteger(obj.high)) {
        return null;
      }
      const high = obj.unsigned ? obj.high >>> 0 : obj.high;
      const low = obj.low >>> 0;
      const n = high * 0x1_0000_0000 + low;
      return Number.isSafeInteger(n) && n >= 0 ? n : null;
    }
  }
  return null;
}

/** Extract declared `fileLength` from a Baileys message payload, if present. */
export function extractMediaFileLength(msg: any): number | null {
  const m = msg?.message;
  if (!m || typeof m !== "object") return null;
  const media =
    m.documentMessage ??
    m.documentWithCaptionMessage?.message?.documentMessage ??
    m.imageMessage ??
    m.videoMessage ??
    m.audioMessage ??
    m.stickerMessage;
  return parseMediaFileLength(media?.fileLength);
}

/** Read a byte stream up to `maxBytes`, destroying it immediately on overflow. */
export async function readStreamWithLimit(
  stream: AsyncIterable<Uint8Array> & { destroy?: (err?: Error) => void },
  maxBytes: number,
): Promise<Buffer> {
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of stream) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    total += buf.length;
    if (total > maxBytes) {
      const err = new Error(
        `Media file too large: exceeded max ${maxBytes} bytes`,
      );
      stream.destroy?.(err);
      throw err;
    }
    chunks.push(buf);
  }
  return Buffer.concat(chunks, total);
}

export class MediaHandler {
  private maxMediaSizeBytes: number;
  private tmpDir: string | null = null;
  private downloadStreamFn?: MediaStreamDownloader;

  constructor(
    mediaMaxSizeMb: number = DEFAULT_WHATSAPP_CONFIG.mediaMaxSizeMb,
    options?: { downloadStream?: MediaStreamDownloader },
  ) {
    this.maxMediaSizeBytes = mediaMaxSizeMb * 1024 * 1024;
    this.downloadStreamFn = options?.downloadStream;
  }

  private ensureTmpDir(): string {
    if (!this.tmpDir || !fs.existsSync(this.tmpDir)) {
      this.tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "kervan-wa-"));
      try {
        fs.chmodSync(this.tmpDir, 0o700);
      } catch {}
    }
    return this.tmpDir;
  }

  /** Keep the enforced cap in sync with `whatsapp.mediaMaxSizeMb` reloads. */
  setMaxMediaSizeMb(mb: number): void {
    this.maxMediaSizeBytes = mb * 1024 * 1024;
  }

  /** 下载 WhatsApp 媒体文件到临时目录（使用 Baileys 的 downloadMediaMessage）。 */
  async downloadMedia(sock: any, msg: any): Promise<MediaFile | null> {
    const declaredLength = extractMediaFileLength(msg);
    if (declaredLength !== null && declaredLength > this.maxMediaSizeBytes) {
      logger.error(
        `Media file too large (declared): ${declaredLength} bytes (max ${this.maxMediaSizeBytes} bytes)`,
      );
      return null;
    }

    const tmpDir = this.ensureTmpDir();

    // 2. 使用 Baileys 的 downloadMediaMessage（流式下载并实时限制大小）
    let buffer: Buffer;
    try {
      const stream = this.downloadStreamFn
        ? await this.downloadStreamFn(msg)
        : ((await (
            await import("@whiskeysockets/baileys")
          ).downloadMediaMessage(
            msg,
            "stream",
            {},
          )) as AsyncIterable<Uint8Array> & {
            destroy?: (err?: Error) => void;
          });
      buffer = await readStreamWithLimit(stream, this.maxMediaSizeBytes);
    } catch (err) {
      logger.error(`Failed to download media: ${err}`);
      return null;
    }

    if (!buffer || buffer.length === 0) return null;
    const message = msg.message ?? {};
    let mimeType = "application/octet-stream";
    let fileName = "file";

    if (message.documentMessage) {
      mimeType = message.documentMessage.mimetype ?? mimeType;
      fileName = message.documentMessage.fileName ?? fileName;
    } else if (message.imageMessage) {
      mimeType = message.imageMessage.mimetype ?? "image/jpeg";
      fileName = message.imageMessage.caption ?? "image";
    } else if (message.videoMessage) {
      mimeType = message.videoMessage.mimetype ?? "video/mp4";
      fileName = "video";
    } else if (message.audioMessage) {
      mimeType = message.audioMessage.mimetype ?? "audio/ogg";
      fileName = "audio";
    } else if (message.stickerMessage) {
      mimeType = message.stickerMessage.mimetype ?? "image/webp";
      fileName = "sticker";
    }

    // 6. 写入临时文件 os.tmpdir()/kervan-wa-{random}/{uuid}.{ext}
    const uuid = crypto.randomUUID();
    const ext = fileName.includes(".")
      ? path.extname(fileName)
      : mimeToExtension(mimeType);
    const tmpPath = path.join(tmpDir, `${uuid}${ext}`);

    try {
      await fs.promises.writeFile(tmpPath, buffer, { mode: 0o600 });
    } catch (err) {
      logger.error(`Failed to write media temp file: ${err}`);
      return null;
    }

    // 7. 返回 MediaFile
    return {
      path: tmpPath,
      mimeType,
      fileName,
      size: buffer.length,
    };
  }

  /** 处理文档消息（PDF/DOCX）：下载 → docUpload RPC → 返回附件块与文件名。 */
  async handleDocument(
    sock: any,
    msg: any,
    ipcClient: IpcClient,
  ): Promise<{ attachment: DocUploadAttachment; fileName: string } | null> {
    // 1. 调用 downloadMedia 下载文件
    const mediaFile = await this.downloadMedia(sock, msg);
    if (!mediaFile) {
      return null;
    }

    try {
      // 2. 调用 docUpload RPC：daemon 返回 { attachment, file_path }，无文档 ID 字段
      const result = await ipcClient.request("docUpload", {
        file_path: mediaFile.path,
      });

      // 3. 返回附件块与文件名。daemon 原样回显请求的 file_path（临时路径，
      //    基名是 uuid），所以文件名优先取 WhatsApp 原始文件名，
      //    仅在缺失时才退回临时基名。
      const fileName = mediaFile.fileName || path.basename(result.file_path);
      return { attachment: result.attachment, fileName };
    } catch (err) {
      logger.error(`docUpload RPC error: ${err}`);
      return null;
    } finally {
      // 4. 清理临时文件
      this.cleanup(mediaFile.path);
    }
  }

  /** 处理图片消息：下载 → 保存为本地文件 → 返回文件路径。 */
  async handleImage(sock: any, msg: any): Promise<string | null> {
    // 1. 调用 downloadMedia 下载文件
    const mediaFile = await this.downloadMedia(sock, msg);
    if (!mediaFile) {
      return null;
    }

    // 2. 返回文件路径（不删除，后续可能需要发送给 daemon）
    return mediaFile.path;
  }

  /** 发送文件到 WhatsApp 对话，自动判断是图片还是文档。 */
  async sendFile(
    sock: any,
    jid: string,
    filePath: string,
    caption?: string,
  ): Promise<void> {
    // 1. Validate regular file, resolve symlinks, and enforce size limit
    let realPath: string;
    let stat: fs.Stats;
    try {
      realPath = await fs.promises.realpath(filePath);
      stat = await fs.promises.stat(realPath);
    } catch {
      throw new Error(`File not found: ${filePath}`);
    }
    if (!stat.isFile()) {
      throw new Error(
        `Cannot send file because target is not a regular file: ${filePath}`,
      );
    }
    if (stat.size > this.maxMediaSizeBytes) {
      throw new Error(
        `File too large: ${stat.size} bytes (max ${this.maxMediaSizeBytes} bytes)`,
      );
    }

    // 2. 读取文件为 Buffer
    const buffer = await fs.promises.readFile(realPath);
    const ext = path.extname(realPath).toLowerCase();
    const basename = path.basename(realPath);

    // 3. 根据 extension 判断是图片还是文档
    if (isImageFile(realPath)) {
      // 4. 图片：sock.sendMessage(jid, { image: buffer, caption })
      await sock.sendMessage(jid, {
        image: buffer,
        caption: caption ?? undefined,
        mimetype: extensionToMime(ext),
      });
    } else {
      // 5. 文档：sock.sendMessage(jid, { document: buffer, fileName: basename, mimetype })
      await sock.sendMessage(jid, {
        document: buffer,
        fileName: basename,
        mimetype: extensionToMime(ext),
        caption: caption ?? undefined,
      });
    }
  }

  /** 清理临时文件（仅限本实例创建的 tmpDir 内）。 */
  cleanup(mediaPath: string): void {
    if (!this.tmpDir) return;
    const base = path.resolve(this.tmpDir) + path.sep;
    const resolved = path.resolve(mediaPath);
    if (!resolved.startsWith(base)) return;
    try {
      fs.unlinkSync(resolved);
    } catch {
      /* ignore */
    }
  }

  /**
   * 清理所有临时文件（shutdown 时调用）。
   */
  cleanupAll(): void {
    if (!this.tmpDir) return;
    try {
      fs.rmSync(this.tmpDir, { recursive: true, force: true });
      this.tmpDir = null;
    } catch {
      /* ignore */
    }
  }
}

// ── 工具函数 ──

/** 从 MIME 类型推断文件扩展名 */
function mimeToExtension(mime: string): string {
  const map: Record<string, string> = {
    "application/pdf": ".pdf",
    "image/png": ".png",
    "image/jpeg": ".jpg",
    "image/jpg": ".jpg",
    "image/webp": ".webp",
    "image/gif": ".gif",
    "image/bmp": ".bmp",
    "image/svg+xml": ".svg",
    "video/mp4": ".mp4",
    "video/webm": ".webm",
    "video/avi": ".avi",
    "audio/ogg": ".ogg",
    "audio/mpeg": ".mp3",
    "audio/mp4": ".m4a",
    "audio/wav": ".wav",
    "audio/aac": ".aac",
    "text/plain": ".txt",
    "text/csv": ".csv",
    "text/html": ".html",
    "application/json": ".json",
    "application/zip": ".zip",
    "application/gzip": ".gz",
    "application/x-tar": ".tar",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
      ".docx",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet":
      ".xlsx",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation":
      ".pptx",
    "application/msword": ".doc",
    "application/vnd.ms-excel": ".xls",
    "application/vnd.ms-powerpoint": ".ppt",
  };

  // Normalize: strip parameters after ;
  const base = mime.split(";")[0].trim().toLowerCase();
  return map[base] ?? ".bin";
}

/** 从文件扩展名推断 MIME 类型 */
function extensionToMime(ext: string): string {
  const map: Record<string, string> = {
    ".png": "image/png",
    ".jpg": "image/jpeg",
    ".jpeg": "image/jpeg",
    ".webp": "image/webp",
    ".gif": "image/gif",
    ".bmp": "image/bmp",
    ".svg": "image/svg+xml",
    ".pdf": "application/pdf",
    ".doc": "application/msword",
    ".docx":
      "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    ".xls": "application/vnd.ms-excel",
    ".xlsx":
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    ".ppt": "application/vnd.ms-powerpoint",
    ".pptx":
      "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    ".txt": "text/plain",
    ".csv": "text/csv",
    ".html": "text/html",
    ".json": "application/json",
    ".zip": "application/zip",
    ".gz": "application/gzip",
    ".tar": "application/x-tar",
    ".mp4": "video/mp4",
    ".webm": "video/webm",
    ".mp3": "audio/mpeg",
    ".ogg": "audio/ogg",
    ".wav": "audio/wav",
  };
  return map[ext] ?? "application/octet-stream";
}

/** 判断文件是否为图片 */
export function isImageFile(filePath: string): boolean {
  const ext = path.extname(filePath).toLowerCase();
  return IMAGE_EXTENSIONS.includes(ext);
}
