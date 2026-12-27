// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const CODE = 'fn main() {\n  let tag = "<script>alert(1)</script>&amp;";\n}\n';
let svelte: typeof import("svelte");
let close: (() => Promise<void>)[] = [];
let load: () => Promise<unknown>;

beforeEach(() => {
  // A fresh page: nothing loaded yet.
  vi.resetModules();
  load = () => vi.importActual("highlight.js/lib/common");
  vi.doMock("highlight.js/lib/common", () => load());
});
afterEach(async () => {
  for (const done of close) await done();
  close = [];
  document.body.innerHTML = "";
  vi.doUnmock("highlight.js/lib/common");
});

async function page() {
  // The same fresh copy of Svelte the component gets.
  svelte = await import("svelte");
  const { default: CodeView } = await import("./CodeView.svelte");
  const { highlighter, loadHighlighter } = await import("./highlight.svelte");
  const open = (code = CODE, lang: string | null = "rust") => {
    const target = document.body.appendChild(document.createElement("div"));
    const view = svelte.mount(CodeView, { target, props: { code, lang } });
    close.push(() => svelte.unmount(view));
    svelte.flushSync();
    return target.querySelector<HTMLElement>("code.hljs")!;
  };
  return { open, highlighter, loadHighlighter };
}

it("shows the exact text at once and colours it when the highlighter arrives", async () => {
  let arrive!: () => void;
  const held = new Promise<void>((done) => (arrive = done));
  const actual = load;
  load = () => held.then(actual);
  const { open, highlighter, loadHighlighter } = await page();
  expect(highlighter()).toBeNull();

  const view = open();
  expect(view.textContent).toBe(CODE);
  expect(view.children).toHaveLength(0);

  arrive();
  await loadHighlighter();
  svelte.flushSync();
  expect(view.textContent).toBe(CODE);
  expect(view.querySelector(".hljs-keyword")?.textContent).toBe("fn");
  expect(view.querySelector("script")).toBeNull();

  // From then on a preview is coloured as soon as it opens.
  const next = open();
  expect(next.innerHTML).toBe(view.innerHTML);
  expect(next.querySelector(".hljs-keyword")).not.toBeNull();
});

it("keeps the code readable when the highlighter can't load, and tries again on the next preview", async () => {
  const actual = load;
  const failing = vi.fn(() => Promise.reject(new Error("offline")));
  load = failing;
  const { open, highlighter, loadHighlighter } = await page();
  const view = open();
  await loadHighlighter();
  svelte.flushSync();
  expect(failing).toHaveBeenCalled();
  expect(highlighter()).toBeNull();
  expect(view.textContent).toBe(CODE);

  load = actual;
  open();
  await loadHighlighter();
  svelte.flushSync();
  // Both the new preview and the one already open.
  for (const code of document.querySelectorAll("code.hljs")) expect(code.querySelector(".hljs-keyword")).not.toBeNull();
});

it("survives a preview closed while the highlighter is still loading", async () => {
  const { open, highlighter, loadHighlighter } = await page();
  open();
  await close.pop()!();
  await loadHighlighter();
  expect(highlighter()).not.toBeNull();
});
