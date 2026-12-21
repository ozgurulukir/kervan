import { describe, expect, it, vi } from "vitest";
import { copyText, downloadText } from "./download";

describe("downloadText", () => {
  it("writes the text through Blob → anchor click → deferred revoke", async () => {
    let seenBlob: Blob | null = null;
    let revoked = "";
    const scheduledFns: Array<() => void> = [];
    const anchor = {
      href: "",
      download: "",
      rel: "",
      style: { display: "" },
      clicks: 0,
      click() {
        this.clicks++;
      },
      parentNode: { removeChild: (_n: unknown) => undefined },
    };
    downloadText("kervan-table.csv", "text/csv;charset=utf-8", "a,b\n1,2", {
      createObjectURL: (blob) => {
        seenBlob = blob;
        return "blob:fake-url";
      },
      revokeObjectURL: (url) => {
        revoked = url;
      },
      makeAnchor: () => anchor,
      appendChild: () => undefined,
      scheduleRevoke: (fn) => {
        scheduledFns.push(fn);
      },
    });
    expect(seenBlob).not.toBeNull();
    expect(await (seenBlob as unknown as Blob).text()).toBe("a,b\n1,2");
    expect((seenBlob as unknown as Blob).type).toBe("text/csv;charset=utf-8");
    expect(anchor.href).toBe("blob:fake-url");
    expect(anchor.download).toBe("kervan-table.csv");
    expect(anchor.rel).toBe("noopener");
    expect(anchor.clicks).toBe(1);
    expect(revoked).toBe(""); // revoke deferred, not same-task
    scheduledFns[0]?.();
    expect(revoked).toBe("blob:fake-url");
  });
});

describe("copyText", () => {
  it("returns the text on synchronous clipboard success", () => {
    const clip = { writeText: (_t: string) => undefined };
    expect(copyText("md", undefined, clip)).toBe("md");
  });

  it("resolves the text on async clipboard success", async () => {
    const clip = { writeText: (_t: string) => Promise.resolve() };
    await expect(copyText("md", undefined, clip)).resolves.toBe("md");
  });

  it("falls back (returns null) when the clipboard rejects or throws", async () => {
    const fallback = vi.fn();
    const rejecting = {
      writeText: (_t: string) => Promise.reject(new Error("denied")),
    };
    await expect(copyText("md", fallback, rejecting)).resolves.toBeNull();
    expect(fallback).toHaveBeenCalledTimes(1);

    const throwing = {
      writeText: (_t: string): void => {
        throw new Error("denied");
      },
    };
    expect(copyText("md", fallback, throwing)).toBeNull();
    expect(fallback).toHaveBeenCalledTimes(2);
  });

  it("falls back when no clipboard is available", () => {
    const fallback = vi.fn();
    expect(copyText("md", fallback, null)).toBeNull();
    expect(fallback).toHaveBeenCalledTimes(1);
  });
});
