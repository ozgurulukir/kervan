/**
 * Socket binding lifecycle for the WhatsApp gateway (#1201).
 *
 * A Baileys reconnect replaces the socket object. Handlers bound to the old
 * emitter keep firing against a dead transport and the new socket has no
 * listeners, so inbound messages are lost. This registry owns the one inbound
 * listener and the one daemon-notification subscription, and replaces them
 * atomically: dispose old bindings first, then install new ones.
 */

// Baileys payloads are untyped protobuf shapes; the gateway narrows them.
// eslint-disable-next-line @typescript-eslint/no-explicit-any
export type SocketListener = (payload: any) => void;
export type DisposeBinding = () => void;

interface SocketEmitter {
  on?: (event: string, listener: SocketListener) => unknown;
  off?: (event: string, listener: SocketListener) => unknown;
  removeListener?: (event: string, listener: SocketListener) => unknown;
}

function emitterOf(sock: unknown): SocketEmitter | null {
  if (typeof sock !== "object" || sock === null) return null;
  const ev = Reflect.get(sock, "ev");
  return typeof ev === "object" && ev !== null ? ev : null;
}

/** Remove one listener without disturbing the socket's other subscriptions. */
export function removeSocketListener(
  sock: unknown,
  event: string,
  listener: SocketListener,
): void {
  const emitter = emitterOf(sock);
  if (!emitter) return;
  if (typeof emitter.off === "function") emitter.off(event, listener);
  else if (typeof emitter.removeListener === "function")
    emitter.removeListener(event, listener);
}

export class SocketBindingRegistry {
  private inboundSocket: unknown = null;
  private inboundEvent = "";
  private inboundListener: SocketListener | null = null;
  private streamDispose: DisposeBinding | null = null;

  /** Replace the inbound listener, disposing the previous socket's binding. */
  bindInbound(sock: unknown, event: string, listener: SocketListener): void {
    this.disposeInbound();
    const emitter = emitterOf(sock);
    if (!emitter || typeof emitter.on !== "function") return;
    emitter.on(event, listener);
    this.inboundSocket = sock;
    this.inboundEvent = event;
    this.inboundListener = listener;
  }

  /** Replace the daemon stream subscription (IpcClient returns an unsubscribe). */
  bindStream(dispose: DisposeBinding | null): void {
    this.streamDispose?.();
    this.streamDispose = dispose;
  }

  disposeInbound(): void {
    if (!this.inboundListener) return;
    removeSocketListener(
      this.inboundSocket,
      this.inboundEvent,
      this.inboundListener,
    );
    this.inboundSocket = null;
    this.inboundEvent = "";
    this.inboundListener = null;
  }

  disposeAll(): void {
    this.disposeInbound();
    this.bindStream(null);
  }
}

export type SocketReplacementHandler = (sock: unknown) => void;

/**
 * Notify only on a real socket replacement: a first socket, a retry of the
 * same object, or a handler from a stale generation must not rebind anything.
 */
export function notifySocketReplacement(
  previous: unknown,
  next: unknown,
  isCurrent: () => boolean,
  handler: SocketReplacementHandler | null,
): void {
  if (previous && previous !== next && isCurrent()) handler?.(next);
}
