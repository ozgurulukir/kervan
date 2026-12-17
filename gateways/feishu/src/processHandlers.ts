/** Feishu's process-level handlers use the shared stay-up policy (#1202). */
import { installGatewayErrorHandlers } from "kervan-ipc/gateway";
import { logger } from "./log.js";

/** Injectable seam: production calls the shared helper with Feishu's logger. */
export function installFeishuErrorHandlers(
  install: typeof installGatewayErrorHandlers = installGatewayErrorHandlers,
): void {
  install(logger);
}
