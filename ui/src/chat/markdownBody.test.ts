// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import * as markdown from "./markdown";
import { MarkdownBody } from "./components/MarkdownBody";

afterEach(() => {
  vi.restoreAllMocks();
});

function mountStreaming(initialText: string, initialStreaming = true) {
  const [text, setText] = createSignal(initialText);
  const [streaming, setStreaming] = createSignal(initialStreaming);
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(
    () =>
      createComponent(MarkdownBody, {
        get text() {
          return text();
        },
        get streaming() {
          return streaming();
        },
      }),
    host,
  );
  return {
    host,
    setText,
    setStreaming,
    cleanup() {
      dispose();
      host.remove();
    },
  };
}

describe("MarkdownBody incremental streaming", () => {
  it("does not re-render settled prefix when appending to the active tail", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("First paragraph\n\nSecond");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(container).not.toBeNull();
      const firstPara = container?.querySelector("p");
      expect(firstPara?.textContent).toBe("First paragraph");
      expect(container?.querySelectorAll(":scope > p")).toHaveLength(2);
      expect(spy.mock.calls).toEqual([
        ["First paragraph\n\n", { plain: true }],
        ["Second", { plain: true }],
      ]);

      spy.mockClear();
      view.setText("First paragraph\n\nSecond updated");
      expect(spy.mock.calls).toEqual([["Second updated", { plain: true }]]);
      expect(container?.querySelector("p")).toBe(firstPara);
      expect(container?.querySelectorAll(":scope > p")[1]?.textContent).toBe(
        "Second updated",
      );

      spy.mockClear();
      view.setText("First paragraph\n\nSecond updated again");
      expect(spy.mock.calls).toEqual([
        ["Second updated again", { plain: true }],
      ]);
      expect(container?.querySelector("p")).toBe(firstPara);
    } finally {
      view.cleanup();
    }
  });

  it("appends only the newly settled chunk when advancing across a blank line", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("P1\n\nP2");
    try {
      const container = view.host.querySelector(".msg-body");
      const p1 = container?.querySelectorAll(":scope > p")[0];
      expect(p1?.textContent).toBe("P1");

      spy.mockClear();
      view.setText("P1\n\nP2 done\n\nP3");
      expect(spy.mock.calls).toEqual([
        ["P2 done\n\n", { plain: true }],
        ["P3", { plain: true }],
      ]);

      const parasAfterP2 = container?.querySelectorAll(":scope > p");
      expect(parasAfterP2).toHaveLength(3);
      expect(parasAfterP2?.[0]).toBe(p1);
      const p2 = parasAfterP2?.[1];
      expect(p2?.textContent).toBe("P2 done");

      spy.mockClear();
      view.setText("P1\n\nP2 done\n\nP3 more");
      expect(spy.mock.calls).toEqual([["P3 more", { plain: true }]]);
      expect(container?.querySelectorAll(":scope > p")[0]).toBe(p1);
      expect(container?.querySelectorAll(":scope > p")[1]).toBe(p2);
    } finally {
      view.cleanup();
    }
  });

  it("keeps unclosed fenced code blocks with blank lines in the active tail", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("Intro\n\n```js\nconst a = 1;\n\nconst b = 2;");
    try {
      const container = view.host.querySelector(".msg-body");
      const intro = container?.querySelector("p");
      expect(intro?.textContent).toBe("Intro");
      expect(spy.mock.calls).toEqual([
        ["Intro\n\n", { plain: true }],
        ["```js\nconst a = 1;\n\nconst b = 2;", { plain: true }],
      ]);

      spy.mockClear();
      const closed =
        "Intro\n\n```js\nconst a = 1;\n\nconst b = 2;\n```\n\nAfter";
      view.setText(closed);
      expect(spy.mock.calls).toEqual([
        ["```js\nconst a = 1;\n\nconst b = 2;\n```\n\n", { plain: true }],
        ["After", { plain: true }],
      ]);
      expect(container?.querySelector("p")).toBe(intro);
      expect(container?.querySelector("pre code")?.textContent).toContain(
        "const b = 2;",
      );
      expect(container?.querySelector(".hljs-keyword")).toBeNull();
    } finally {
      view.cleanup();
    }
  });

  it("settles CRLF text at blank-line boundaries and keeps the settled node mounted", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("First\r\n\r\nSecond");
    try {
      const container = view.host.querySelector(".msg-body");
      const firstPara = container?.querySelector("p");
      expect(firstPara?.textContent).toBe("First");
      expect(spy.mock.calls).toEqual([
        ["First\r\n\r\n", { plain: true }],
        ["Second", { plain: true }],
      ]);

      spy.mockClear();
      view.setText("First\r\n\r\nSecond updated");
      expect(spy.mock.calls).toEqual([["Second updated", { plain: true }]]);
      expect(container?.querySelector("p")).toBe(firstPara);
      expect(container?.querySelectorAll(":scope > p")[1]?.textContent).toBe(
        "Second updated",
      );
    } finally {
      view.cleanup();
    }
  });

  it("keeps unclosed tilde fences with blank lines in the active tail", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("Intro\n\n~~~\nconst a = 1;\n\nconst b = 2;");
    try {
      const container = view.host.querySelector(".msg-body");
      const intro = container?.querySelector("p");
      expect(intro?.textContent).toBe("Intro");
      expect(spy.mock.calls).toEqual([
        ["Intro\n\n", { plain: true }],
        ["~~~\nconst a = 1;\n\nconst b = 2;", { plain: true }],
      ]);

      spy.mockClear();
      const closed = "Intro\n\n~~~\nconst a = 1;\n\nconst b = 2;\n~~~\n\nAfter";
      view.setText(closed);
      expect(spy.mock.calls).toEqual([
        ["~~~\nconst a = 1;\n\nconst b = 2;\n~~~\n\n", { plain: true }],
        ["After", { plain: true }],
      ]);
      expect(container?.querySelector("p")).toBe(intro);
      expect(container?.querySelector("pre code")?.textContent).toContain(
        "const b = 2;",
      );
      expect(container?.querySelector(".hljs-keyword")).toBeNull();
    } finally {
      view.cleanup();
    }
  });

  it("resets cleanly without stale HTML when text shrinks or changes", () => {
    const view = mountStreaming("Alpha\n\nBeta\n\nGamma");
    try {
      expect(view.host.textContent).toContain("Alpha");
      expect(view.host.textContent).toContain("Beta");

      view.setText("Replacement\n\nTail");
      const paras = view.host.querySelectorAll(".msg-body > p");
      expect(paras).toHaveLength(2);
      expect(paras[0]?.textContent).toBe("Replacement");
      expect(paras[1]?.textContent).toBe("Tail");
      expect(view.host.textContent).not.toContain("Alpha");

      view.setText("Short");
      expect(view.host.querySelectorAll(".msg-body > p")).toHaveLength(1);
      expect(view.host.textContent?.trim()).toBe("Short");
      expect(view.host.textContent).not.toContain("Replacement");

      view.setText("");
      expect(view.host.querySelector(".msg-body")?.innerHTML).toBe("");

      view.setText("   \n\n");
      view.setText("Short");
      expect(view.host.textContent?.trim()).toBe("Short");
    } finally {
      view.cleanup();
    }
  });

  it("switches to the single full non-streaming parse when finalized", () => {
    const doc = [
      "See [ref link][r].",
      "",
      "```js",
      "const x = 1;",
      "```",
      "",
      "[r]: https://example.com",
    ].join("\n");
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming(doc, true);
    try {
      const link = view.host.querySelector("a");
      expect(link?.getAttribute("href")).toBe("https://example.com");
      expect(link?.textContent).toBe("ref link");
      expect(view.host.querySelector(".hljs-keyword")).toBeNull();

      spy.mockClear();
      view.setStreaming(false);
      expect(spy.mock.calls).toEqual([[doc]]);
      expect(view.host.querySelector("a")?.getAttribute("href")).toBe(
        "https://example.com",
      );
      expect(view.host.querySelector(".hljs-keyword")).not.toBeNull();
    } finally {
      view.cleanup();
    }
  });

  it("resolves reference links during streaming once definitions arrive", () => {
    const view = mountStreaming("Intro\n\nSee [x][r].\n\n");
    try {
      const container = view.host.querySelector(".msg-body");
      const intro = container?.querySelector("p");
      expect(intro?.textContent).toBe("Intro");

      view.setText("Intro\n\nSee [x][r].\n\n[r]: https://e.com");
      const link = container?.querySelector("a");
      expect(link?.getAttribute("href")).toBe("https://e.com");
      expect(link?.textContent).toBe("x");
      expect(container?.querySelector("p")).toBe(intro);
    } finally {
      view.cleanup();
    }
  });

  it("resolves reference links when definitions precede usages", () => {
    const view = mountStreaming("[r]: https://e.com\n\nSee [x][r].");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(container?.querySelector("a")?.getAttribute("href")).toBe(
        "https://e.com",
      );
      expect(container?.querySelector("a")?.textContent).toBe("x");
    } finally {
      view.cleanup();
    }
  });

  it("renders loose lists spanning blank lines as one element during streaming", () => {
    const view = mountStreaming("- a\n\n- b\n\nAfter");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(container?.querySelectorAll(":scope > ul")).toHaveLength(1);
      expect(container?.querySelectorAll(":scope > ul > li")).toHaveLength(2);
      expect(container?.querySelector(":scope > p")?.textContent).toBe("After");
    } finally {
      view.cleanup();
    }
  });

  it("renders blockquotes spanning blank lines as one element during streaming", () => {
    const view = mountStreaming("> a\n>\n> b\n\nAfter");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(container?.querySelectorAll(":scope > blockquote")).toHaveLength(
        1,
      );
      expect(
        container?.querySelectorAll(":scope > blockquote > p"),
      ).toHaveLength(2);
    } finally {
      view.cleanup();
    }
  });

  it("renders indented code blocks spanning blank lines as one element during streaming", () => {
    const view = mountStreaming("    a\n\n    b\n\nAfter");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(container?.querySelectorAll(":scope > pre")).toHaveLength(1);
      expect(container?.querySelector("pre code")?.textContent).toContain(
        "a\n\nb",
      );
    } finally {
      view.cleanup();
    }
  });

  it("settles a single-line triple-backtick paragraph", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("```code```\n\nAfter");
    try {
      const container = view.host.querySelector(".msg-body");
      expect(spy.mock.calls).toEqual([
        ["```code```\n\n", { plain: true }],
        ["After", { plain: true }],
      ]);
      expect(container?.querySelector("code")?.textContent).toBe("code");
      expect(container?.querySelectorAll(":scope > p")).toHaveLength(2);
    } finally {
      view.cleanup();
    }
  });

  it("does not duplicate non-definition bracket lines in the tail", () => {
    const cases = [
      "[foo]: bar baz\n\nTail",
      "\t[r]: https://e.com\n\nTail",
      "[r]: https://e.com trailing\n\nTail",
    ];
    for (const doc of cases) {
      const view = mountStreaming(doc);
      try {
        expect(view.host.querySelector(".msg-body")?.innerHTML).toBe(
          markdown.renderMarkdown(doc, { plain: true }),
        );
      } finally {
        view.cleanup();
      }
    }
  });

  it("keeps the first definition authoritative across settled chunks", () => {
    const first = "[r]: https://first.com\n\nPara.\n\n";
    const second = first + "[r]: https://second.com\n\nSee [x][r].\n\nAfter";
    const view = mountStreaming(first);
    try {
      view.setText(second);
      expect(view.host.querySelector("a")?.getAttribute("href")).toBe(
        "https://first.com",
      );
      expect(view.host.innerHTML).toContain(
        markdown.renderMarkdown(second, { plain: true }),
      );
    } finally {
      view.cleanup();
    }
  });

  it("settles GFM task lists incrementally without disabling settling", () => {
    const spy = vi.spyOn(markdown, "renderMarkdown");
    const view = mountStreaming("- [x] done\n\n- [ ] todo\n\nAfter");
    try {
      expect(spy.mock.calls).toEqual([
        ["- [x] done\n\n- [ ] todo\n\n", { plain: true }],
        ["After", { plain: true }],
      ]);
      const container = view.host.querySelector(".msg-body");
      expect(container?.querySelectorAll(":scope > ul")).toHaveLength(1);
      expect(
        container?.querySelectorAll('input[type="checkbox"]'),
      ).toHaveLength(2);
    } finally {
      view.cleanup();
    }
  });

  it("keeps four-tilde same-line fences open like the full parse", () => {
    const doc = "~~~~code~~~~\n\n[r]: https://bad.com\n\nAfter";
    const view = mountStreaming(doc);
    try {
      expect(view.host.querySelector(".msg-body")?.innerHTML).toBe(
        markdown.renderMarkdown(doc, { plain: true }),
      );
    } finally {
      view.cleanup();
    }
  });

  it("keeps hostile HTML sanitized across settled chunks and tail", () => {
    const view = mountStreaming(
      '<img src=x onerror="window.__pwned=1">\n\n<script>window.__pwned=2</script>',
    );
    try {
      const html = view.host.innerHTML;
      expect(html).not.toContain("<script");
      expect(html).not.toMatch(/onerror/i);
      expect(html).not.toContain("<img src=x");
    } finally {
      view.cleanup();
    }
  });
});
