/**
 * Workspace-trust handshake for the desktop transport (#1240).
 *
 * Mirrors the web gateway's trust card (`kervan-web/src/ws_trust.rs`):
 * when `initialize` is refused with a structured `workspace_untrusted`
 * error, the surface shows one card; a grant runs `initialize` (home
 * session, outside the gate) then `trust.add` over a fresh bridge
 * connection, and the tab reloads into the now-trusted workspace.
 */
import { rpcErrorInfo, type TrustPending } from "./gatewayActions";
import { RawRequester, type StatefulTransport } from "./rawRequester";
import type { WireFrame } from "./types";

export { type TrustPending };

function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : {};
}

/** Build the pending-trust state from an initialize error, if it is one. */
export function trustPendingFromError(
  error: unknown,
  cwd: string,
  session: string,
): TrustPending | null {
  const data = asRecord(rpcErrorInfo(error).data);
  if (data.code !== "workspace_untrusted") return null;
  return {
    canonicalPath:
      typeof data.canonical_path === "string" && data.canonical_path
        ? data.canonical_path
        : cwd,
    pathSha256:
      typeof data.path_sha256 === "string" ? data.path_sha256 : undefined,
    reason: typeof data.reason === "string" ? data.reason : undefined,
    remediation:
      typeof data.remediation === "string" ? data.remediation : undefined,
    cwd,
    session,
  };
}

export function trustCardFrame(pending: TrustPending): WireFrame {
  return {
    type: "trustCard",
    data: {
      canonical_path: pending.canonicalPath,
      ...(pending.pathSha256 ? { path_sha256: pending.pathSha256 } : {}),
      ...(pending.reason ? { reason: pending.reason } : {}),
      ...(pending.remediation ? { remediation: pending.remediation } : {}),
      message: `Workspace trust is required for ${pending.canonicalPath}.`,
      cwd: pending.cwd,
      session: pending.session,
    },
  };
}

export function trustErrorFrame(pending: TrustPending): WireFrame {
  return {
    type: "trustError",
    data: {
      session: pending.session,
      message: "Trust grant failed; see gateway log.",
      remediation: `run \`kervan trust add '${pending.canonicalPath}'\` then \`kervan config reload\` on the host`,
    },
  };
}

function waitForOpen(
  transport: StatefulTransport,
  timeoutMs: number,
): Promise<boolean> {
  if (transport.state === "open") return Promise.resolve(true);
  const onStateChange = transport.onStateChange;
  if (!onStateChange) return Promise.resolve(false);
  return new Promise((resolve) => {
    let settled = false;
    const finish = (value: boolean) => {
      if (settled) return;
      settled = true;
      unsubscribe();
      clearTimeout(timer);
      resolve(value);
    };
    const unsubscribe = onStateChange((state) => {
      if (state === "open") finish(true);
      else if (state === "exhausted" || state === "closed") finish(false);
    });
    const timer = setTimeout(() => finish(false), timeoutMs);
  });
}

export { waitForOpen };

export interface TrustResolutionDeps {
  emit(frame: WireFrame): void;
  close(): void;
  createGrantTransport?: () => StatefulTransport;
}

/** Drive one trust-card decision to its terminal frame, then close. */
export async function resolveTrustFlow(
  pending: TrustPending,
  choice: "full" | "read-only" | "deny",
  deps: TrustResolutionDeps,
): Promise<void> {
  if (choice === "deny") {
    deps.emit({ type: "trustDenied", data: { session: pending.session } });
    deps.close();
    return;
  }
  if (!deps.createGrantTransport) {
    deps.emit(trustErrorFrame(pending));
    deps.close();
    return;
  }
  try {
    const result = asRecord(
      await grantTrust(pending, choice, deps.createGrantTransport),
    );
    deps.emit({
      type: "trustGranted",
      data: {
        scope: choice,
        entry: result.entry ?? null,
        session: pending.session,
      },
    });
  } catch {
    deps.emit(trustErrorFrame(pending));
  }
  deps.close();
}

/**
 * Run the grant handshake over a fresh bridge connection and return the
 * `trust.add` result entry. Throws on any failure; the caller closes the
 * grant transport either way.
 */
export async function grantTrust(
  pending: TrustPending,
  scope: "full" | "read-only",
  createGrantTransport: () => StatefulTransport,
): Promise<unknown> {
  const grant = createGrantTransport();
  try {
    grant.connect();
    if (!(await waitForOpen(grant, 10_000))) {
      throw new Error("grant transport did not open");
    }
    const requests = new RawRequester(grant, "k-trust");
    const off = grant.onFrame((frame) => requests.handleResponse(frame));
    try {
      await requests.request("initialize", {
        cwd: pending.cwd,
        settings: {},
        protocol_version: "1",
        shared_session_id: "home",
      });
      return await requests.request("trust.add", {
        path: pending.canonicalPath,
        scope,
        via: "desktop",
      });
    } finally {
      off();
    }
  } finally {
    grant.close();
  }
}
