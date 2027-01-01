/**
 * Gateway-script candidate resolution for `/telegram start` (#1192).
 *
 * A cwd checkout can plant `gateways/telegram/src/gateway.ts` and get it
 * executed by the operator's CLI. The cwd candidate is therefore absent by
 * default and reachable only under the explicit `KERVAN_DEV_WORKSPACE_BIN`
 * opt-in; whichever candidate is chosen is still passed through
 * `verifyCoreBinary` at the spawn site. Env, cwd, and existence are injectable
 * so the ordering can be proven without touching the host filesystem.
 */
import * as fs from "node:fs";
import * as path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Directory of the calling module, decoded from its URL (#1524).
 *
 * `URL.pathname` percent-encodes spaces, `#` and `%`, so an install under
 * such a directory resolved a scriptDir that never exists on disk;
 * `fileURLToPath` decodes (and strips the leading `/` off a Windows drive
 * letter) the way the filesystem expects.
 */
export function scriptDirFromModuleUrl(moduleUrl: string | URL): string {
  return path.dirname(fileURLToPath(moduleUrl));
}

export interface TelegramGatewayScriptOptions {
  homeDir: string;
  scriptDir: string;
  cwd?: string;
  env?: NodeJS.ProcessEnv;
  exists?: (candidate: string) => boolean;
}

const GATEWAY_REL = path.join("gateways", "telegram", "src", "gateway.ts");
const LEGACY_REL = path.join("kervan-telegram", "src", "gateway.ts");

/** Candidate paths in priority order; cwd is included only with the dev opt-in. */
export function telegramGatewayCandidates(
  options: TelegramGatewayScriptOptions,
): string[] {
  const cwd = options.cwd ?? process.cwd();
  const env = options.env ?? process.env;
  return [
    path.join(options.homeDir, GATEWAY_REL),
    path.resolve(options.scriptDir, "..", "..", "..", GATEWAY_REL),
    ...(env.KERVAN_DEV_WORKSPACE_BIN ? [path.join(cwd, GATEWAY_REL)] : []),
    path.join(options.homeDir, LEGACY_REL),
  ];
}

/** First existing candidate, else the first one so refusal names a real path. */
export function selectTelegramGatewayScript(
  options: TelegramGatewayScriptOptions,
): string {
  const candidates = telegramGatewayCandidates(options);
  const exists = options.exists ?? ((p: string) => fs.existsSync(p));
  return candidates.find((p) => exists(p)) ?? candidates[0];
}
