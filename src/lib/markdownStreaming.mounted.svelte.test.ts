// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import DOMPurify from "dompurify";
import Markdown from "./Markdown.svelte";
import { MarkdownBlocks, renderMarkdown } from "./markdown";
import { projects } from "./projects.svelte";
import type { Thread } from "./api.svelte";

const REPLY = [
  "## Plan for T1\n\nSee [the notes][n] and thread 2, then **check** `T1`.", "Setext title\n===",
  "- one\n- two\n  - nested *item*\n\n  loose text", "1. first\n2. second", "> quoted\n> text with <b>raw</b> HTML",
  "```rust\nfn main() {}\n\n// T1 stays plain\n```", "| a | b |\n|---|---|\n| 1 | T2 |", "***", "    indented code",
  "<script>alert(1)</script> ![x](https://example.com/x.png) [bad](javascript:alert(1))",
  "~~~\nunclosed & <escaped>\n~~~", "line one  \nline two https://example.com/a", "[n]: https://example.com/notes \"Notes\"", "Done.",
].join("\n\n");

let stop: (() => void) | undefined;
afterEach(() => {
  stop?.();
  stop = undefined;
  projects.threads = {};
  vi.restoreAllMocks();
});
function show(props: { text: string; streaming?: boolean; projectId?: string | null }) {
  const target = document.body.appendChild(document.createElement("main"));
  const state = $state(props);
  const component = mount(Markdown, { target, props: state });
  flushSync();
  const before = stop;
  stop = () => { before?.(); void unmount(component); target.remove(); };
  return { state, md: () => target.querySelector(".md")! };
}
const html = (el: Element) => el.innerHTML.replace(/<!---->/g, "");
const worker = (id: string, number: number, project = "p") => ({ id, number, title: `Worker ${id}`, kind: "worker", project_id: project }) as Thread;

describe("a reply that is still being written", () => {
  // In parts, so that a slow machine stays within the time limit. What a step does depends only on the step before
  // it, which each part draws first, so together they still cover every character and every step between two.
  const PARTS = 12, start = (part: number) => Math.floor((REPLY.length + 1) * part / PARTS);
  it.each(Array.from({ length: PARTS }, (_, part) => [start(part), start(part + 1) - 1]))(
    "has the same blocks as the whole reply after every character (%i to %i)", (from, to) => {
      const blocks = new MarkdownBlocks();
      if (from) blocks.render(REPLY.slice(0, from - 1));
      for (let n = from; n <= to; n++) {
        const text = REPLY.slice(0, n);
        const whole = renderMarkdown(text, false);
        expect(blocks.render(text).join(""), JSON.stringify(text.slice(-30))).toBe(whole);
        expect(new MarkdownBlocks().render(text).join("")).toBe(whole); // all blocks at once
      }
    });

  it("shows what the finished reply shows, with thread links and copy buttons", () => {
    projects.threads = { p: [worker("a", 1), worker("b", 2)], other: [worker("c", 1, "other")] };
    const live = show({ text: "", streaming: true, projectId: "p" });
    for (let n = 0; n <= REPLY.length; n += 7) {
      live.state.text = REPLY.slice(0, n);
      flushSync();
      if (n % 35) continue;
      const whole = show({ text: live.state.text, projectId: "p" });
      expect(html(live.md())).toBe(html(whole.md()));
    }
    live.state.text = REPLY;
    flushSync();
    const links = [...live.md().querySelectorAll<HTMLElement>("a.thread-link")];
    expect(new Set(links.map(a => a.dataset.thread))).toEqual(new Set(["a", "b"]));
    expect(live.md().querySelectorAll("button.codecopy")).toHaveLength(3);
    expect(live.md().querySelectorAll("script, img, [href^='javascript']")).toHaveLength(0);
  });

  it("sanitizes and replaces only the block being written", () => {
    const start = Array.from({ length: 50 }, (_, i) => `Paragraph ${i}`).join("\n\n");
    const live = show({ text: start, streaming: true });
    const finished = [...live.md().children].slice(0, 49);
    const sanitize = vi.spyOn(DOMPurify, "sanitize");
    for (let n = 1; n <= 20; n++) {
      live.state.text = start + " more".repeat(n);
      flushSync();
    }
    expect(sanitize).toHaveBeenCalledTimes(20);
    expect(sanitize.mock.calls.every(([dirty]) => String(dirty).startsWith("<p>Paragraph 49"))).toBe(true);
    expect([...live.md().children].slice(0, 49)).toEqual(finished);
    expect([...live.md().children].slice(0, 49).every((el, i) => el === finished[i])).toBe(true);
  });

  it("reads the workers once for all blocks, and links again only the block whose worker changed", () => {
    const all = Array.from({ length: 500 }, (_, i) => worker(`w${i + 1}`, i + 1));
    projects.threads = { p: all.slice(0, 499) };
    const parse = vi.spyOn(JSON, "parse"), walk = vi.spyOn(document, "createTreeWalker"), sanitize = vi.spyOn(DOMPurify, "sanitize");
    const counts = () => {
      const n = [parse.mock.calls.length, walk.mock.calls.length, sanitize.mock.calls.length];
      for (const spy of [parse, walk, sanitize]) spy.mockClear();
      return n;
    };
    const text = all.map(t => `See T${t.number}.`).join("\n\n");
    const live = show({ text, streaming: true, projectId: "p" });
    const links = () => live.md().querySelectorAll("a.thread-link").length;
    expect(links()).toBe(499);
    expect(counts()).toEqual([1, 500, 1]);
    const before = [...live.md().children];
    const changed = () => [...live.md().children].flatMap((el, i) => el === before[i] ? [] : i);

    live.state.text = text + " More";
    flushSync();
    expect(counts()).toEqual([0, 1, 1]);
    expect(changed()).toEqual([499]);
    projects.threads = { p: all };
    flushSync();
    expect(links()).toBe(500);
    expect(counts()).toEqual([1, 1, 0]);
    expect(changed()).toEqual([499]);
    projects.threads = { p: [{ ...all[0], title: "Renamed" }, ...all.slice(1)] };
    flushSync();
    expect(counts()).toEqual([1, 1, 0]);
    expect(changed()).toEqual([0, 499]);
    expect(live.md().querySelector<HTMLElement>("a.thread-link")!.title).toContain("Renamed");
    live.state.text = text + " More, as T1 said";
    flushSync();
    expect(counts()).toEqual([0, 1, 1]);
    expect(links()).toBe(501);
  });

  it("keeps blocks without links when the first worker appears", () => {
    const live = show({ text: "Keep this selected\n\nSee T1", streaming: true, projectId: "p" });
    const first = live.md().firstChild;
    document.getSelection()!.selectAllChildren(live.md().querySelector("p")!);
    projects.threads = { p: [worker("a", 1)] };
    flushSync();
    expect(live.md().querySelector("a.thread-link")).not.toBeNull();
    expect(live.md().firstChild).toBe(first);
    expect(document.getSelection()!.toString()).toBe("Keep this selected");
  });

  it("keeps a block that has a worker's number only inside other inline code when that worker appears or changes", () => {
    projects.threads = { p: [worker("z", 9)] };
    const live = show({ streaming: true, projectId: "p", text:
      "- Keep this selected\n- Run `cargo test T2 --all` and `T2 T3`\n\n  ```js\n  const wide = 1; // T2\n  ```\n\nAsk T2, `T2` or thread 3\n\nLast" });
    const list = live.md().firstChild!;
    const pre = live.md().querySelector("pre")!, copy = live.md().querySelector<HTMLElement>("button.codecopy")!;
    pre.scrollLeft = 120;
    copy.focus();
    document.getSelection()!.selectAllChildren(live.md().querySelector("li p")!);
    const links = () => [...live.md().querySelectorAll<HTMLElement>("a.thread-link")].map(a => [a.textContent, a.dataset.thread, a.title.split(": ")[1]]);
    const stays = () => {
      expect(live.md().firstChild).toBe(list);
      expect(list.contains(pre) && list.contains(copy)).toBe(true);
      expect(pre.scrollLeft).toBe(120);
      expect(document.activeElement).toBe(copy);
      expect(document.getSelection()!.toString()).toBe("Keep this selected");
      expect((list as Element).querySelector("a")).toBeNull();
      expect(html(live.md())).toBe(html(show({ text: live.state.text, projectId: "p" }).md()));
    };
    expect(links()).toEqual([]);
    for (const [threads, expected] of [
      [[worker("b", 2)], [["T2", "b", "Worker b"], ["T2", "b", "Worker b"]]],
      [[{ ...worker("b", 2), title: "Renamed" }], [["T2", "b", "Renamed"], ["T2", "b", "Renamed"]]],
      [[{ ...worker("b", 2), title: "Renamed" }, worker("c", 3)], [["T2", "b", "Renamed"], ["T2", "b", "Renamed"], ["thread 3", "c", "Worker c"]]],
      [[worker("c", 3)], [["thread 3", "c", "Worker c"]]],
    ] as const) {
      projects.threads = { p: [worker("z", 9), ...threads] };
      flushSync();
      expect(links()).toEqual(expected);
      stays();
    }
  });

  it("keeps a selection in the finished part", () => {
    const live = show({ text: "Keep this selected\n\nStill", streaming: true });
    document.getSelection()!.selectAllChildren(live.md().querySelector("p")!);
    live.state.text += " writing\n\n```js\nx";
    flushSync();
    expect(document.getSelection()!.toString()).toBe("Keep this selected");
  });

  it("updates earlier blocks when a link's address, a worker or another reply arrives", () => {
    const live = show({ text: "See [notes] by T1\n\nNext", streaming: true, projectId: "p" });
    expect(live.md().querySelector("a")).toBeNull();
    live.state.text += "\n\n[notes]: https://example.com/n";
    flushSync();
    expect(live.md().querySelector("a")?.getAttribute("href")).toBe("https://example.com/n");
    projects.threads = { p: [worker("a", 1)] };
    flushSync();
    expect(live.md().querySelector<HTMLElement>("a.thread-link")?.dataset.thread).toBe("a");
    live.state.projectId = "other";
    flushSync();
    expect(live.md().querySelector("a.thread-link")).toBeNull();
    live.state.text = "Retry";
    flushSync();
    expect(html(live.md())).toBe("<p>Retry</p>\n");
  });

  it("keeps the page's elements, selection, Copy focus and sideways scroll when it is finished", () => {
    const text = "Keep this selected\n\n```js\nconst wide = 1;\n```\n\n- one\n- two\n\nLast wor";
    const live = show({ text, streaming: true });
    const before = [...live.md().childNodes];
    const pre = live.md().querySelector("pre")!, copy = live.md().querySelector<HTMLElement>("button.codecopy")!;
    pre.scrollLeft = 120;
    copy.focus();
    document.getSelection()!.selectAllChildren(live.md().querySelector("p")!);
    live.state.streaming = false;
    live.state.text = text + "ds.";
    flushSync();
    const after = [...live.md().childNodes];
    const last = before.map(node => node.nodeName).lastIndexOf("P");
    expect(after.slice(0, last).every((node, i) => node === before[i])).toBe(true);
    expect(after.filter(node => !before.includes(node)).map(node => node.textContent!.trim()).join("")).toBe("Last words.");
    expect(document.activeElement).toBe(copy);
    expect(live.md().querySelector("pre")).toBe(pre);
    expect(pre.scrollLeft).toBe(120);
    expect(document.getSelection()!.toString()).toBe("Keep this selected");
    expect(html(live.md())).toBe(html(show({ text: text + "ds." }).md()));
  });

  it("touches nothing when the finished reply is what was streamed", async () => {
    const live = show({ text: REPLY, streaming: true });
    const changes = new MutationObserver(() => {});
    changes.observe(live.md(), { childList: true, subtree: true, characterData: true, attributes: true });
    live.state.streaming = false;
    flushSync();
    expect(changes.takeRecords()).toEqual([]);
  });

  it("starts over for a retry, also of a reply that was not seen being written", () => {
    for (const streaming of [true, false]) {
      const live = show({ text: "One\n\n```\ncode\n```", streaming });
      live.state.streaming = false;
      flushSync();
      live.state.text = "";
      live.state.streaming = true;
      flushSync();
      expect(html(live.md())).toBe("");
      live.state.text = "Two";
      flushSync();
      live.state.streaming = false;
      flushSync();
      expect(html(live.md())).toBe("<p>Two</p>\n");
      live.state.text = "";
      flushSync();
      expect(html(live.md())).toBe("");
    }
  });
});
