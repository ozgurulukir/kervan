/**
 * Daemon discovery and connection, backed by the shared ts-ipc connector.
 */
import { DaemonConnector } from "kervan-ipc/daemon";

export { type DaemonInfo, selectNewestDaemon } from "kervan-ipc/daemon";
export { DaemonConnector } from "kervan-ipc/daemon";

/** Preconfigured for the WhatsApp gateway's session tag. */
export function createDaemonConnector(): DaemonConnector {
  return new DaemonConnector({
    sessionTag: process.env.KERVAN_WHATSAPP_SESSION || "home",
  });
}
