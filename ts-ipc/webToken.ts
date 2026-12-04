import { randomBytes } from "node:crypto";
import type { KervanConfig } from "./config.js";

/**
 * Create a persistent Web UI token when `kervan init` finds none (#864).
 *
 * An unset token made `kervan-web` generate an ephemeral in-memory token and
 * redact it from the URL it prints, so first-run onboarding required editing
 * config by hand. The token is 16 random bytes (32 hex chars) and is written
 * through `saveConfig`, which already applies the owner-only mode.
 *
 * Returns `true` when a token was generated; never prints or returns it.
 */
export function ensureWebToken(config: KervanConfig): boolean {
  const current = config.web?.token;
  if (typeof current === "string" && current.trim() !== "") return false;
  const token = randomBytes(16).toString("hex");
  config.web = { ...(config.web ?? {}), token };
  // Keep the legacy mirror coherent for readers that still look there.
  config.gateways = {
    ...(config.gateways ?? {}),
    web: { ...(config.gateways?.web ?? {}), token },
  };
  return true;
}
