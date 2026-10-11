/**
 * Config loader for WhatsApp Gateway.
 * Reads the `whatsapp` section from ~/.baoclaw/config.json.
 */
import * as fs from "fs";
import {
  configPath as sharedConfigPath,
  loadConfig as loadSharedConfig,
  DEFAULT_WHATSAPP_CONFIG,
  type WhatsAppConfig,
} from "baoclaw-ipc/config";
import { validateE164 } from "./allowlist.js";

export type { WhatsAppConfig };
export const DEFAULTS: WhatsAppConfig = DEFAULT_WHATSAPP_CONFIG;

export function defaultConfigPath(): string {
  return sharedConfigPath();
}

/**
 * Load the whatsapp section from the config file.
 * Missing file or invalid JSON returns defaults.
 * Missing fields are filled with defaults; unknown fields are preserved in the raw object.
 */
export function loadWhatsAppConfig(configPath?: string): WhatsAppConfig {
  const cfg = loadSharedConfig(configPath);
  return cfg.whatsapp ?? { ...DEFAULTS };
}

export function validateAllowFrom(config: WhatsAppConfig): string[] {
  return config.allowFrom.filter(validateE164);
}

/**
 * Watch the config file for changes and invoke onChange with the new config.
 * Returns the FSWatcher so the caller can close it.
 */
export function watchConfig(
  configPath: string,
  onChange: (config: WhatsAppConfig) => void,
): fs.FSWatcher {
  let debounce: ReturnType<typeof setTimeout> | null = null;
  return fs.watch(configPath, () => {
    if (debounce) clearTimeout(debounce);
    debounce = setTimeout(() => {
      onChange(loadWhatsAppConfig(configPath));
    }, 500);
  });
}
