/**
 * Daemon discovery and connection, backed by the shared ts-ipc connector.
 */
import { DaemonConnector } from "kervan-ipc";

export { type DaemonInfo, selectNewestDaemon } from "kervan-ipc";
export { DaemonConnector } from "kervan-ipc";

/** Preconfigured for the Feishu gateway's session tag. */
export function createDaemonConnector(): DaemonConnector {
  return new DaemonConnector({
    sessionTag: process.env.KERVAN_FEISHU_SESSION || "home",
  });
}
