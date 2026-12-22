/**
 * Dedicated control connection for abort/permission RPCs (#1240).
 *
 * Mirrors the web gateway's ControlChannel: a second daemon connection
 * with its own `initialize` handshake, so control RPCs land while the
 * main connection's serial loop is parked inside a turn. Setup failure
 * degrades to the main connection; notifications on the control
 * connection are drained (responses only).
 */
import { RawRequester, type StatefulTransport } from "./rawRequester";
import { waitForOpen } from "./gatewayTrust";

export class ControlChannel {
  private readonly requester: RawRequester | null;
  private ready: Promise<boolean> | null = null;

  constructor(
    private readonly control: StatefulTransport | null,
    private readonly init: { cwd: string; sharedSessionId: string } | false,
  ) {
    this.requester = control ? new RawRequester(control, "kc") : null;
    control?.onFrame((frame) => {
      this.requester?.handleResponse(frame);
    });
  }

  connect(): void {
    if (!this.control) return;
    this.control.connect();
    this.ready = this.initialize();
  }

  retry(): void {
    if (!this.control) return;
    if (this.control.retry) this.control.retry();
    else this.control.connect();
    this.ready = this.initialize();
  }

  close(): void {
    this.requester?.rejectAll(new Error("Transport closed"));
    this.control?.close();
  }

  async request(
    method: string,
    params: unknown,
    fallback: () => Promise<unknown>,
  ): Promise<unknown> {
    if (this.requester && this.ready) {
      const ready = await Promise.race([
        this.ready,
        new Promise<boolean>((resolve) =>
          setTimeout(() => resolve(false), 3000),
        ),
      ]);
      if (ready) return this.requester.request(method, params);
    }
    return fallback();
  }

  private async initialize(): Promise<boolean> {
    if (!this.control || !this.requester) return false;
    if (!(await waitForOpen(this.control, 10_000))) return false;
    if (this.init === false) return true;
    try {
      await this.requester.request("initialize", {
        cwd: this.init.cwd,
        settings: {},
        protocol_version: "1",
        shared_session_id: this.init.sharedSessionId,
      });
      return true;
    } catch {
      return false;
    }
  }
}
