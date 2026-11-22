/**
 * Daemon discovery and connection for the Telegram gateway.
 *
 * Connection/retry is owned by the shared `DaemonConnector`; the only
 * Telegram-specific behavior is the initialize-param override for
 * KERVAN_TELEGRAM_CWD / KERVAN_TELEGRAM_SESSION and the richer SessionState
 * derived from the initialize response.
 */
import { DaemonConnector, type DaemonInfo, type IpcClient } from "kervan-ipc";
import { createLogger } from "kervan-ipc/logger";
import { SessionState, InitializeResult } from "./commands.js";

const logger = createLogger("telegram");

export interface TelegramDaemonConnection {
  client: IpcClient;
  info: DaemonInfo;
  sessionState: SessionState;
  connector: DaemonConnector;
  /** Effective initialize params — reused by the control channel. */
  initParams: Record<string, unknown>;
  /** This connection's shared-session id (null on legacy daemons). */
  clientId: number | null;
}

/**
 * Connect to daemon with retry, applying the Telegram cwd/session overrides
 * through `DaemonConnector.initParamsOverride` (no forked connect loop).
 */
export async function connectToDaemon(
  maxWaitMs = 60_000,
  retryIntervalMs = 5_000,
): Promise<TelegramDaemonConnection> {
  const telegramSession = process.env.KERVAN_TELEGRAM_SESSION || "home";
  const connector = new DaemonConnector({
    sessionTag: "telegram",
    initParamsOverride: (params) => ({
      ...params,
      cwd: process.env.KERVAN_TELEGRAM_CWD || params.cwd,
      shared_session_id: telegramSession,
    }),
  });

  const { client, info, clientId } = await connector.discoverAndConnect(
    maxWaitMs,
    retryIntervalMs,
    telegramSession,
  );

  const initResult = connector.lastInitResult as Partial<InitializeResult>;
  const sessionState: SessionState = {
    resumed: Boolean(initResult?.resumed),
    messageCount: initResult?.message_count ?? 0,
    sessionId: initResult?.session_id ?? telegramSession,
    shared: Boolean(initResult?.shared),
  };
  if (sessionState.resumed) {
    logger.info(
      `Resumed session ${sessionState.sessionId} (${sessionState.messageCount} messages)`,
    );
  }
  if (sessionState.shared) {
    logger.info(
      `Joined shared session ${sessionState.sessionId} (${sessionState.messageCount} messages)`,
    );
  }

  return {
    client,
    info,
    sessionState,
    connector,
    initParams: connector.lastInitParams,
    clientId,
  };
}
