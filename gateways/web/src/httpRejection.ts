/**
 * HTTP-side refusals for the web gateway.
 *
 * The post-handshake refusals already share `rejectionLog`; the pre-handshake
 * 401s used to write one raw line per guess. Keeping the refusal builder here
 * gives both surfaces one keyed, throttled journal path without growing
 * `server.ts` past its length cap.
 */
import type { ServerResponse } from "http";
import type { AuthDecision } from "./authSession.js";
import { loggable, type RejectionLog } from "./rejectionLog.js";
import { securityResponseHeaders } from "./securityHeaders.js";

export type HttpRefusal = (
  res: ServerResponse,
  decision: AuthDecision,
  surface: string,
  key: string,
  remote: string | undefined,
) => void;

/** One keyed refusal: repeated guesses collapse into one journal line. */
export function createHttpRefusal(log: RejectionLog): HttpRefusal {
  return (res, decision, surface, key, remote) => {
    const throttled = decision.status === 429;
    log.log(
      key,
      `[web-auth] ${decision.status} refusal on ${loggable(surface)} ` +
        `from ${loggable(remote ?? "unknown")}` +
        (throttled ? " (throttled)" : ""),
    );
    res.writeHead(decision.status ?? 401, {
      ...securityResponseHeaders(),
      ...(throttled
        ? {
            "Retry-After": String(
              Math.ceil((decision.retryAfterMs ?? 0) / 1000),
            ),
          }
        : {}),
    });
    res.end(
      throttled
        ? "Too Many Requests: token attempts throttled. Retry later.\n"
        : "Unauthorized: Missing or invalid authentication token.\n",
    );
  };
}
