import { describe, expect, it } from "vitest";
import {
  STREAM_STICK_THRESHOLD_PX,
  bottomGap,
  createRenderScheduler,
  collectDefinitions,
  findSafeSettleIndex,
  findSettleIndex,
  isNearBottom,
} from "./streamUx";

describe("streamUx", () => {
  it("computes bottom gap and stick threshold", () => {
    expect(STREAM_STICK_THRESHOLD_PX).toBe(96);
    expect(
      bottomGap({ scrollHeight: 1000, scrollTop: 500, clientHeight: 500 }),
    ).toBe(0);
    expect(
      isNearBottom({ scrollHeight: 1096, scrollTop: 0, clientHeight: 1000 }),
    ).toBe(true);
    expect(
      isNearBottom({ scrollHeight: 1097, scrollTop: 0, clientHeight: 1000 }),
    ).toBe(false);
    expect(isNearBottom(null)).toBe(true);
  });

  it("coalesces renders to one frame and flushes synchronously", () => {
    const frames: Array<() => void> = [];
    let runs = 0;
    const scheduler = createRenderScheduler((cb) => frames.push(cb));
    scheduler.request(() => runs++);
    scheduler.request(() => (runs += 10));
    expect(frames).toHaveLength(1);
    frames.shift()?.();
    expect(runs).toBe(10);

    scheduler.request(() => (runs += 100));
    expect(scheduler.flush()).toBe(true);
    expect(runs).toBe(110);
    expect(scheduler.flush()).toBe(false);
    frames.shift()?.();
    expect(runs).toBe(110);
  });

  it("finds a fence-aware markdown settle boundary", () => {
    expect(findSettleIndex("hello")).toBe(0);
    expect(findSettleIndex("para1\n\npara2")).toBe("para1\n\n".length);
    expect(findSettleIndex("done\n\n")).toBe(6);
    expect(findSettleIndex("done\n")).toBe(0);
    const fenced = "```js\nx = 1;\n\ny = 2;\n```\n\nafter";
    expect(findSettleIndex(fenced)).toBe(fenced.indexOf("after"));
    expect(findSettleIndex("```js\nx\n``` trailing\n\nafter")).toBe(0);
    expect(findSettleIndex("intro\n\n```python\nprint(1);\n\nmore")).toBe(
      "intro\n\n".length,
    );
  });

  it("treats a same-line closed backtick fence as inline code", () => {
    expect(findSettleIndex("```code```\n\nAfter")).toBe(
      "```code```\n\n".length,
    );
    expect(findSettleIndex("````code````\n\nAfter")).toBe(
      "````code````\n\n".length,
    );
    expect(findSettleIndex("```code```")).toBe(0);
    expect(findSettleIndex("```js\nx\n``` trailing\n\nafter")).toBe(0);
    // Marked allows tildes in a tilde fence's info string, so these open fences.
    expect(findSettleIndex("~~~code~~~\n\nAfter")).toBe(0);
    expect(findSettleIndex("~~~~code~~~~\n\nAfter")).toBe(0);
    const closed = "~~~~code~~~~\n\nAfter\n~~~~\n\nTail";
    expect(findSettleIndex(closed)).toBe(closed.indexOf("Tail"));
  });

  it("holds back boundaries with unresolved reference definitions", () => {
    const doc = "See [x][r].\n\n[r]: https://e.com";
    expect(findSafeSettleIndex(doc)).toBe(0);
    expect(findSafeSettleIndex(doc + "\n\nMore")).toBe((doc + "\n\n").length);
    expect(findSafeSettleIndex("See [x].\n\n[x]: https://e.com\n\nMore")).toBe(
      "See [x].\n\n[x]: https://e.com\n\n".length,
    );
    expect(findSafeSettleIndex("See [^1].\n\n[^1]: note\n\nMore")).toBe(
      "See [^1].\n\n[^1]: note\n\n".length,
    );
    expect(findSafeSettleIndex("Plain\n\n[r]: https://e.com\n\nMore")).toBe(
      "Plain\n\n[r]: https://e.com\n\n".length,
    );
  });

  it("collects reference definitions outside fences", () => {
    expect(
      collectDefinitions(
        "[r]: https://e.com\n\n```\n[fake]: https://bad.com\n```\n\n[^1]: note",
      ),
    ).toBe("[r]: https://e.com\n[^1]: note");
    expect(
      collectDefinitions(
        '[foo]: bar baz\n\n\t[r]: https://tab.com\n\n[r]: <https://e.com> "title"\n\n[r]: https://e.com trailing\n\n~~~~\n[fake]: https://bad.com\n~~~~',
      ),
    ).toBe('[r]: <https://e.com> "title"');
  });

  it("does not treat GFM task checkboxes as unresolved reference usages", () => {
    const doc = "- [x] done\n\n- [ ] todo\n\nAfter";
    expect(findSafeSettleIndex(doc)).toBe(
      "- [x] done\n\n- [ ] todo\n\n".length,
    );
    expect(findSafeSettleIndex("1. [X] done\n\n2. [ ] todo\n\nAfter")).toBe(
      "1. [X] done\n\n2. [ ] todo\n\n".length,
    );
  });

  it("holds back blank lines inside loose lists and indented code", () => {
    expect(findSafeSettleIndex("- a\n\n- b\n\n")).toBe(0);
    expect(findSafeSettleIndex("- a\n\n- b\n\nAfter")).toBe(
      "- a\n\n- b\n\n".length,
    );
    expect(findSafeSettleIndex("1. a\n\n2. b\n\nAfter")).toBe(
      "1. a\n\n2. b\n\n".length,
    );
    expect(findSafeSettleIndex("    a\n\n    b\n\n")).toBe(0);
    expect(findSafeSettleIndex("    a\n\n    b\n\nAfter")).toBe(
      "    a\n\n    b\n\n".length,
    );
    expect(findSafeSettleIndex("- a\n\nAfter")).toBe("- a\n\n".length);
    expect(findSafeSettleIndex("> a\n\n> b\n\nAfter")).toBe(
      "> a\n\n> b\n\n".length,
    );
  });
});
