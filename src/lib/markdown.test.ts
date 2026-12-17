// @vitest-environment jsdom
import { describe, expect, it } from "vitest";
import { codeBlocks, renderMarkdown } from "./markdown";

describe("renderMarkdown", () => {
  it("renders ordinary Markdown", () => {
    const h = renderMarkdown("**bold** and `code`\n\n- a\n- b");
    expect(h).toContain("<strong>bold</strong>");
    expect(h).toContain("<code>code</code>");
    expect(h).toContain("<li>a</li>");
  });

  it("never lets model HTML into the page", () => {
    const evil = [
      "<script>alert(1)</script>",
      '<img src=x onerror="alert(1)">',
      '<iframe src="https://example.com"></iframe>',
      '<a href="javascript:alert(1)">x</a>',
      "[click](javascript:alert(1))",
      '<style>body{display:none}</style>',
      '<form action="https://x"><input name=a></form>',
      "![img](https://example.com/track.png)",
    ].join("\n\n");
    // Check the parsed result, not the string: escaped text like "&lt;img onerror=…&gt;" is harmless.
    const doc = new DOMParser().parseFromString(renderMarkdown(evil), "text/html");
    expect(doc.querySelectorAll("script, img, iframe, style, form, input, object, embed, link, meta").length).toBe(0);
    for (const el of doc.body.querySelectorAll("*")) {
      for (const a of el.attributes) expect(a.name.startsWith("on")).toBe(false);
    }
    for (const a of doc.querySelectorAll("a")) expect(a.getAttribute("href") ?? "").toMatch(/^(https?:|mailto:|#|$)/);
  });

  it("keeps safe links only", () => {
    expect(renderMarkdown("[ok](https://example.com)")).toContain('href="https://example.com"');
    const doc = new DOMParser().parseFromString(renderMarkdown("[x](file:///etc/passwd)"), "text/html");
    expect([...doc.querySelectorAll("a")].some((a) => (a.getAttribute("href") ?? "").startsWith("file:"))).toBe(false);
  });

  it("finds fenced code blocks", () => {
    expect(codeBlocks("text\n```rust\nfn a() {}\n```\n")).toEqual([{ lang: "rust", code: "fn a() {}\n" }]);
  });
});
