/** Stream-UX pure helpers migrated from `stream-ux.js` (#1237). */
export const STREAM_STICK_THRESHOLD_PX = 96;

export interface ScrollMetrics {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
}

export function bottomGap(el: ScrollMetrics): number {
  return el.scrollHeight - el.scrollTop - el.clientHeight;
}

export function isNearBottom(
  el: ScrollMetrics | null | undefined,
  threshold: number = STREAM_STICK_THRESHOLD_PX,
): boolean {
  if (!el) return true;
  return bottomGap(el) <= threshold;
}

export interface RenderScheduler {
  readonly pending: boolean;
  request(run: () => void): void;
  flush(): boolean;
  cancel(): void;
}

/** rAF-coalescing scheduler: at most one frame in flight, latest run wins. */
export function createRenderScheduler(
  scheduleFrame: (callback: () => void) => void,
): RenderScheduler {
  let pendingRun: (() => void) | null = null;
  let frameQueued = false;

  const fire = () => {
    frameQueued = false;
    const run = pendingRun;
    pendingRun = null;
    run?.();
  };

  return {
    get pending() {
      return frameQueued;
    },
    request(run) {
      pendingRun = run;
      if (!frameQueued) {
        frameQueued = true;
        scheduleFrame(fire);
      }
    },
    flush() {
      if (!frameQueued) return false;
      frameQueued = false;
      const run = pendingRun;
      pendingRun = null;
      run?.();
      return true;
    },
    cancel() {
      frameQueued = false;
      pendingRun = null;
    },
  };
}

/**
 * Fence-aware markdown settle boundary: index just past the last blank line
 * outside any fenced code block (`0` = nothing settled yet).
 */
export function findSettleIndex(text: string): number {
  let settle = 0;
  let idx = 0;
  let fence: string | null = null;
  while (idx <= text.length) {
    const nl = text.indexOf("\n", idx);
    const end = nl === -1 ? text.length : nl;
    const line = text.slice(idx, end);
    const lead = line.length - line.trimStart().length;
    const body = line.slice(lead);
    if (
      !fence &&
      lead <= 3 &&
      (body.startsWith("```") || body.startsWith("~~~"))
    ) {
      fence = body.slice(0, 3);
    } else if (fence && lead <= 3 && body.startsWith(fence)) {
      if (body.slice(3).trim() === "") fence = null;
    } else if (!fence && nl !== -1 && line.trim() === "") {
      settle = nl + 1;
    }
    if (nl === -1) break;
    idx = nl + 1;
  }
  return settle;
}
