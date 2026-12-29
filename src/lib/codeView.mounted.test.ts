// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";

// Each test loads fresh copies of Svelte and the highlighter, which can be slow on a busy machine.
vi.setConfig({ testTimeout: 60_000 });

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

/** Opens a preview whose highlighter waits for `arrive`. */
async function waiting(code = CODE, lang: string | null = "rust") {
  let release!: () => void;
  const held = new Promise<void>((done) => (release = done));
  const actual = load;
  load = () => held.then(actual);
  const { open, loadHighlighter } = await page();
  const view = open(code, lang);
  const settle = async () => {
    svelte.flushSync();
    await svelte.tick();
    await Promise.resolve();
  };
  return { view, settle, arrive: async () => { release(); await loadHighlighter(); await settle(); } };
}

it.each([["forwards", false], ["backwards", true]])("keeps text selected %s when the colours arrive", async (_, backwards) => {
  const { view, arrive } = await waiting();
  const text = [...view.childNodes].find((n) => n.nodeType === Node.TEXT_NODE)!;
  const start = CODE.indexOf("main"), end = CODE.indexOf("alert");
  const selection = getSelection()!;
  if (backwards) selection.setBaseAndExtent(text, end, text, start);
  else selection.setBaseAndExtent(text, start, text, end);

  await arrive();
  expect(view.querySelector(".hljs-keyword")).not.toBeNull();
  expect(selection.toString()).toBe(CODE.slice(start, end));
  const order = selection.anchorNode!.compareDocumentPosition(selection.focusNode!);
  expect(order & (backwards ? Node.DOCUMENT_POSITION_PRECEDING : Node.DOCUMENT_POSITION_FOLLOWING)).toBeTruthy();
});

it("leaves a selection elsewhere alone, and keeps one that only ends in the code", async () => {
  const { view, arrive } = await waiting();
  const outside = document.body.insertBefore(document.createElement("p"), document.body.firstChild);
  outside.textContent = "before";
  const text = [...view.childNodes].find((n) => n.nodeType === Node.TEXT_NODE)!;
  const selection = getSelection()!;
  selection.setBaseAndExtent(outside.firstChild!, 2, text, 7);
  await arrive();
  expect([selection.anchorNode, selection.anchorOffset]).toEqual([outside.firstChild, 2]);
  const inside = document.createRange();
  inside.setStart(view, 0);
  inside.setEnd(selection.focusNode!, selection.focusOffset);
  expect(inside.toString()).toBe(CODE.slice(0, 7));
});

it.each(["in the code", "beside it"])("waits for the end of a drag that starts %s before it colours", async (where) => {
  const { view, arrive, settle } = await waiting();
  const beside = document.body.appendChild(document.createElement("p"));
  // Whoever is beside it may keep the event to itself.
  beside.addEventListener("pointerdown", (e) => e.stopPropagation());
  (where === "in the code" ? view : beside).dispatchEvent(new Event("pointerdown", { bubbles: true }));
  await arrive();
  expect(view.querySelector("span")).toBeNull();
  window.dispatchEvent(new Event("pointerup"));
  await settle();
  expect(view.querySelector(".hljs-keyword")).not.toBeNull();
});

it("shows all of a large file in an unknown language", async () => {
  // A stand-in for the guess: the real one tries every language, which takes seconds for this much text.
  const highlightAuto = vi.fn((part: string) => ({ value: `<span class="hljs-keyword">${part}</span>` }));
  load = async () => ({ default: { getLanguage: () => undefined, highlightAuto } });
  // The limit for guessing the language falls inside the emoji.
  const start = "some plain words\n".repeat(12_000).slice(0, 199_999);
  const code = start + "\u{1F600}<b>&amp;\nthe end\n";
  const { view, arrive } = await waiting(code, "unknown");
  expect(view.textContent).toBe(code);
  await arrive();
  expect(highlightAuto.mock.calls).toEqual([[start]]);
  expect(view.querySelector(".hljs-keyword")!.textContent).toBe(start);
  expect(view.textContent).toBe(code);
  expect(view.querySelector("b")).toBeNull();
  expect(view.closest(".code")!.querySelector(".nums")!.textContent).toBe(code.split("\n").map((_, i) => i + 1).join("\n"));
});

it("keeps NUL and other control characters in place, and the selection after them", async () => {
  const controls = Array.from({ length: 32 }, (_, i) => String.fromCharCode(i)).join("");
  const { view, arrive } = await waiting(`// ${controls}\nfn main() {}\n`);
  const shown = view.textContent!;
  expect(shown).toContain("// \uFFFD\u0001");
  const text = [...view.childNodes].find((n) => n.nodeType === Node.TEXT_NODE)!;
  const start = shown.indexOf("main");
  getSelection()!.setBaseAndExtent(text, start, text, start + 4);
  await arrive();
  expect(view.querySelector(".hljs-keyword")).not.toBeNull();
  expect(view.textContent).toBe(shown);
  expect(getSelection()!.toString()).toBe("main");
});

it.each(["\f\n", "\n\f", "\f", "\n\n", " \t\n", "\r\n\f\r", "\0\f\n", "\u00a0\ufeff"])("keeps %j at the start, and the selection after it", async (start) => {
  const { view, arrive } = await waiting(`${start}fn main() {}\n${start}`);
  const shown = view.textContent!;
  expect(shown).toBe(`${start}fn main() {}\n${start}`.replace(/\r\n?/g, "\n").replaceAll("\0", "\uFFFD"));
  const text = [...view.childNodes].find((n) => n.nodeType === Node.TEXT_NODE)!;
  const at = shown.indexOf("main");
  getSelection()!.setBaseAndExtent(text, at, text, at + 4);
  await arrive();
  expect(view.querySelector(".hljs-keyword")?.textContent).toBe("fn");
  expect(view.textContent).toBe(shown);
  expect(getSelection()!.toString()).toBe("main");
});

it("still removes everything but coloured spans from the highlighter's output", async () => {
  const value = '\f<span class="hljs-keyword" onclick="x()" style="color:red">fn</span><img src=x onerror="x()"><script>x()</script><a href="javascript:x()">k</a>';
  load = async () => ({ default: { getLanguage: () => ({}), highlight: () => ({ value }) } });
  const { view, arrive } = await waiting();
  await arrive();
  const tags = [...view.querySelectorAll("*")];
  expect(tags.map((t) => [t.localName, t.getAttributeNames()])).toEqual([["span", ["class"]]]);
  expect(view.textContent).toBe("\ffnk");
});

it.each([
  ["another version", { code: "fn other() {}\n", lang: "rust" }],
  ["the same text as another language", { code: CODE, lang: "typescript" }],
])("tries again after a failed download when an open preview switches to %s", async (_, next) => {
  const actual = load;
  load = () => Promise.reject(new Error("offline"));
  const { loadHighlighter, highlighter } = await page();
  const { default: Switching } = await import("./CodeViewSwitch.test.svelte");
  const target = document.body.appendChild(document.createElement("div"));
  const shell = svelte.mount(Switching, { target, props: { code: CODE, lang: "rust" } });
  close.push(() => svelte.unmount(shell));
  svelte.flushSync();
  await loadHighlighter();
  const view = target.querySelector("code.hljs")!;
  expect(highlighter()).toBeNull();

  load = actual;
  shell.show(next);
  svelte.flushSync();
  // Only the switch may start the download: this waits for it without asking for one.
  await vi.waitFor(() => expect(highlighter()).not.toBeNull(), { timeout: 30_000 });
  svelte.flushSync();
  await svelte.tick();
  // The same component, now coloured.
  expect(target.querySelector("code.hljs")).toBe(view);
  expect(view.querySelector("span")).not.toBeNull();
  expect(view.textContent).toBe(next.code);
});

it("shows Windows line endings the same before and after colouring", async () => {
  const { view, arrive } = await waiting(CODE.replaceAll("\n", "\r\n"));
  expect(view.textContent).toBe(CODE);
  await arrive();
  expect(view.textContent).toBe(CODE);
});
