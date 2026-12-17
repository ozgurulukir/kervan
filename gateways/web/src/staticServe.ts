/**
 * Static file serving for the gateway: public-directory resolution, the MIME
 * table, path containment, and the response itself (validators + gzip, via
 * `staticAssets`).
 *
 * It lives here rather than in `server.ts` so the serving rules are testable
 * without booting the gateway, and so the server file stays inside its length
 * ratchet. `server.ts` keeps the *gates* (token, Host header, method) — this
 * module assumes a request already passed them.
 */
import * as fs from "fs";
import * as path from "path";
import { createLogger } from "kervan-ipc/logger";
import {
  createRejectionLog,
  loggable,
  type RejectionLog,
} from "./rejectionLog.js";
import { securityResponseHeaders } from "./securityHeaders.js";
import { AssetCache, respondWithAsset } from "./assetCache.js";

const logger = createLogger("web");

/**
 * Seam for tests: the request is optional so a fake can ignore it.
 * `extraHeaders` lets the caller add response headers to one served file
 * (the entry document's session cookie, #731) without putting them on every
 * static asset.
 */
export type StaticServe = (
  res: import("http").ServerResponse,
  urlPath: string,
  req?: import("http").IncomingMessage,
  extraHeaders?: import("http").OutgoingHttpHeaders,
) => Promise<void>;

export const MIME: Record<string, string> = {
  ".html": "text/html",
  ".css": "text/css",
  ".js": "application/javascript",
  ".mjs": "application/javascript",
  ".json": "application/json",
  ".png": "image/png",
  ".svg": "image/svg+xml",
  ".ico": "image/x-icon",
  ".txt": "text/plain",
  ".map": "application/json",
  ".woff": "font/woff",
  ".woff2": "font/woff2",
};

/** True only when `candidate` is `root` itself or sits beneath it. */
export function isContained(root: string, candidate: string): boolean {
  const rel = path.relative(root, candidate);
  return (
    rel === "" ||
    (rel !== ".." && !rel.startsWith(".." + path.sep) && !path.isAbsolute(rel))
  );
}

/**
 * A public directory is usable only when it is a real directory whose
 * index.html resolves *inside* it. This is what validates the cwd fallback,
 * which otherwise accepted any attacker-influenced `./public` that happened to
 * contain a file with the right name (including a symlink out of the tree).
 */
export function validatePublicDir(candidate: string): string | null {
  try {
    const root = fs.realpathSync.native(path.resolve(candidate));
    if (!fs.statSync(root).isDirectory()) return null;
    const index = fs.realpathSync.native(path.join(root, "index.html"));
    if (!isContained(root, index) || !fs.statSync(index).isFile()) return null;
    return root;
  } catch {
    return null;
  }
}

/**
 * The repo layout puts the entry document in `../public` next to the source,
 * but the deployed layout under `$KERVAN_HOME` and an ad-hoc `tsx` run differ,
 * so three strategies are tried in order of specificity. Every one — including
 * the cwd fallback — goes through the same realpath-based validator.
 */
export function getPublicDir(): string {
  const candidates: string[] = [];
  const scriptPath = process.argv[1];
  if (scriptPath)
    candidates.push(path.join(path.dirname(scriptPath), "..", "public"));
  try {
    const thisFile = decodeURIComponent(new URL(import.meta.url).pathname);
    candidates.push(path.join(path.dirname(thisFile), "..", "public"));
  } catch {}
  candidates.push(path.join(process.cwd(), "public"));
  for (const candidate of candidates) {
    const valid = validatePublicDir(candidate);
    if (valid) return valid;
  }
  logger.error("Cannot find a valid public directory!");
  // A sentinel with no files, not an unvalidated `./public`: serving must fail
  // closed when none of the candidates passed containment.
  return path.resolve("__kervan_public_missing__");
}

export const PUBLIC_DIR = getPublicDir();

/**
 * One cache for the process, keyed by (mtimeMs, size): vendor JS is 4.2 MB
 * identity and ~1.2 MB gzipped, and it must be compressed once per file
 * version, not once per request.
 */
const assetCache = new AssetCache();

/**
 * Serve one path out of PUBLIC_DIR. Answers 403 outside the directory, 404
 * when the file is gone, 304 when the client's validator matches, and 200
 * with gzip when it is accepted.
 */
export function createStaticServe(
  root: string = PUBLIC_DIR,
  opts: { rejectionLog?: RejectionLog } = {},
): StaticServe {
  const rootReal =
    validatePublicDir(root) ??
    (() => {
      // A root without a valid index.html (a test dir of assets, or a missing
      // dir) still resolves realpath so containment uses one canonical base.
      try {
        return fs.realpathSync.native(path.resolve(root));
      } catch {
        return path.resolve(root);
      }
    })();
  const refusal =
    opts.rejectionLog ?? createRejectionLog({ warn: (m) => logger.warn(m) });
  return async (res, urlPath, req, extraHeaders) => {
    const filePath = path.resolve(
      path.join(rootReal, urlPath === "/" ? "index.html" : urlPath),
    );
    // Lexical check first: a sibling directory such as "public-evil" cannot
    // pass a bare startsWith(root) prefix test.
    if (!isContained(rootReal, filePath)) {
      res.writeHead(403, securityResponseHeaders());
      res.end("Forbidden");
      return;
    }
    // Reads follow symlinks, so resolve the requested path and re-check AFTER
    // canonicalization. A link inside public/ to a file outside is refused
    // before its bytes ever reach the cache or the response.
    let canonical = filePath;
    try {
      canonical = await fs.promises.realpath(filePath);
    } catch {
      // Dangling link or missing file: `respondWithAsset` answers 404 below.
    }
    if (!isContained(rootReal, canonical)) {
      res.writeHead(403, securityResponseHeaders());
      res.end("Forbidden");
      return;
    }
    const asset = await respondWithAsset({
      cache: assetCache,
      absPath: canonical,
      contentType: MIME[path.extname(canonical)] || "application/octet-stream",
      acceptEncoding: req?.headers["accept-encoding"],
      ifNoneMatch: req?.headers["if-none-match"],
    });
    if (!asset) {
      const key = `404@${loggable(urlPath)}`;
      refusal.log(key, `[web-static] 404 for ${loggable(urlPath)}`);
      res.writeHead(404, securityResponseHeaders());
      res.end("Not Found");
      return;
    }
    res.writeHead(asset.status, {
      ...asset.headers,
      ...extraHeaders,
      // Security headers win: an extra-header caller must not be able to
      // relax the CSP or Referrer-Policy on the entry document.
      ...securityResponseHeaders(),
    });
    // A 304 carries no body by definition; the browser keeps its stored copy.
    res.end(asset.body ?? undefined);
  };
}

export const serveStatic: StaticServe = createStaticServe();
