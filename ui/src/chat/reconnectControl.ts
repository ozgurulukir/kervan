/**
 * One click-to-retry control per page (#781, #782, #789) migrated from
 * `reconnectControl.js`. Injectable document/window keep tests hermetic.
 */
export interface RetryControl {
  offer(
    onRetry: () => void,
    statusText?: string,
    cwd?: string,
    rowEl?: unknown,
  ): (() => void) | null;
  release(): void;
}

export interface RetryControlEnv {
  document?: Document;
  window?: Window;
}

interface RowTarget {
  appendChild(node: unknown): unknown;
}

export function createRetryControl(env: RetryControlEnv = {}): RetryControl {
  let armed: (() => void) | null = null;

  const release = () => {
    if (armed) armed();
  };

  const offer = (
    onRetry: () => void,
    statusText?: string,
    cwd?: string,
    rowEl?: unknown,
  ): (() => void) | null => {
    release();
    const doc =
      env.document ?? (typeof document !== "undefined" ? document : undefined);
    const win =
      env.window ?? (typeof window !== "undefined" ? window : undefined);
    if (!doc || !win) return null;
    const bar = doc.getElementById("status-bar");
    const text = doc.getElementById("status-text");
    if (!bar || !text) return null;
    const beforeText = text.textContent;
    const beforeClass = text.className;
    text.textContent = statusText || "Disconnected";
    text.className = "error";
    const btn = doc.createElement("button");
    btn.type = "button";
    btn.className = "status-retry";
    btn.textContent = "Retry";
    let rowBtn: HTMLButtonElement | null = null;
    if (rowEl && typeof (rowEl as RowTarget).appendChild === "function") {
      rowBtn = doc.createElement("button");
      rowBtn.type = "button";
      rowBtn.className = "msg-retry";
      rowBtn.textContent = "Retry";
    }
    let released = false;
    const disarm = () => {
      if (released) return;
      released = true;
      armed = null;
      win.removeEventListener("kervan:connected", onConnected as EventListener);
      btn.remove();
      if (rowBtn) rowBtn.remove();
      text.textContent = beforeText;
      text.className = beforeClass;
    };
    const onPress = () => {
      disarm();
      onRetry();
    };
    btn.addEventListener("click", onPress);
    if (rowBtn) rowBtn.addEventListener("click", onPress);
    const onConnected = (evt: Event) => {
      const detail = (evt as CustomEvent<{ cwd?: string }>).detail;
      const connectedCwd = detail?.cwd;
      if (cwd && connectedCwd && connectedCwd !== cwd) return;
      disarm();
    };
    win.addEventListener("kervan:connected", onConnected as EventListener);
    bar.appendChild(btn);
    if (rowEl && rowBtn) (rowEl as RowTarget).appendChild(rowBtn);
    armed = disarm;
    return disarm;
  };

  return { offer, release };
}
