/**
 * Shared process-level error handlers for gateways.
 *
 * Policy: log and stay up. A gateway that dies takes its chat surface with
 * it, and the surfaces without a systemd unit (`deploy/systemd/README.md`)
 * have nothing to restart them — WhatsApp and Feishu run on-demand, so a
 * crash is silent until a user pings the bot. Staying up keeps the surface
 * reachable; per-turn watchdogs and reconnect loops contain the wedged
 * states a thrown callback can leave behind. Supervised surfaces (telegram)
 * prefer a clean exit so their unit restarts them; they should not adopt
 * this helper.
 */

import { createLogger } from "../logger.js";

/**
 * Install `uncaughtException` / `unhandledRejection` handlers that log and
 * keep the process alive. Idempotent: a second call replaces nothing and
 * registers nothing (Node re-emits a warning on duplicate registration of
 * the same event with a different listener).
 */
export function installGatewayErrorHandlers(
  logger: ReturnType<typeof createLogger>,
): void {
  const alreadyInstalled =
    process.listenerCount("uncaughtException") > 0 ||
    process.listenerCount("unhandledRejection") > 0;
  if (alreadyInstalled) return;

  const describe = (err: unknown): string =>
    err instanceof Error ? err.message : String(err);

  process.on("uncaughtException", (err) => {
    logger.error(`Uncaught exception (gateway staying up): ${describe(err)}`);
  });
  process.on("unhandledRejection", (reason) => {
    logger.error(
      `Unhandled rejection (gateway staying up): ${describe(reason)}`,
    );
  });
}
