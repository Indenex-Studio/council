// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import WorkerMap from "./WorkerMap.svelte";
import type { WorkItem } from "./work";

const target = document.createElement("main");
const open = vi.fn();
let view: ReturnType<typeof mount>;
const task = (number: number, options: Partial<WorkItem> = {}) => ({
  id: "id" + number, number, title: "Task " + number, label: "Running", icon: "run",
  tone: "var(--ok)", status: "working", dependencies: [], blockers: [], ...options,
}) as WorkItem;
function show(rows: WorkItem[], stale = false) {
  document.body.append(target);
  view = mount(WorkerMap, { target, props: { rows, stale, open } });
  flushSync();
}
const button = (name: string) => [...target.querySelectorAll("button")].find(b =>
  b.textContent.trim() === name || b.getAttribute("aria-label") === name)!;
const links = () => [...target.querySelectorAll("li")];
const edges = () => [...target.querySelectorAll(".board svg > path[marker-end]")];
const nodes = () => [...target.querySelectorAll<HTMLButtonElement>(".board button")];
afterEach(async () => {
  await unmount(view);
  target.replaceChildren();
  target.remove();
  open.mockReset();
  vi.unstubAllGlobals();
});

it("traces each relationship with keyboard focus and opens either thread only on activation", () => {
  show([
    task(1, { status: "done", icon: "done", label: "Done" }),
    task(2, { dependencies: ["id1"] }),
    task(3, { dependencies: ["id2"], blockers: ["id2"], status: "queued", icon: "blocked", label: "Blocked" }),
    task(4, { reviewOf: "id1" }),
  ]);
  expect(edges().map(e => e.getAttribute("marker-end")?.split("-").pop())).toEqual(["waiting)", "review)", "dependency)"]);
  expect(links().map(l => l.querySelector(".relation")?.textContent)).toEqual(["waits for", "reviews", "depends on"]);
  const node = nodes().find(n => n.textContent.includes("T2"))!;
  flushSync(() => node.focus());
  expect(edges().filter(e => e.classList.contains("traced"))).toHaveLength(2);
  flushSync(() => button("List").click());
  expect(nodes()).toHaveLength(0);
  const targets = links()[0].querySelectorAll("button");
  targets[0].focus();
  expect(document.activeElement).toBe(targets[0]);
  expect(open).not.toHaveBeenCalled();
  targets[0].click();
  targets[1].click();
  expect(open.mock.calls).toEqual([["id3"], ["id2"]]);
});

it("preserves cycles and self-links while keeping missing and archived targets unclickable", () => {
  show([
    task(1, { dependencies: ["id2", "id2"], cycle: true }),
    task(2, { dependencies: ["id1"], cycle: true }),
    task(3, { dependencies: ["id3"], cycle: true }),
    task(4, { dependencies: ["missing-owner", "id5"] }),
    task(5, { archived: true }),
    task(6),
    task(7, { dependencies: null }),
  ]);
  expect(target.textContent).toContain("Dependency cycle");
  expect(target.textContent).toContain("T1 and T2 depend on each other");
  expect(edges()).toHaveLength(3);
  for (const edge of edges()) expect(edge.getAttribute("d")).not.toMatch(/NaN|Infinity/);
  expect(nodes()).toHaveLength(6);
  expect(target.textContent).not.toMatch(/T5|missing-owner/);
  const missing = links().filter(l => l.textContent.includes("Task unavailable"));
  expect(missing).toHaveLength(2);
  for (const l of missing) expect(l.querySelectorAll("button")).toHaveLength(1);
  expect(links()[5].textContent).toContain("No links");
  expect(links()[6].textContent).toContain("Dependencies unknown");
  flushSync(() => button("Filter").click());
  const select = target.querySelector("select")!;
  select.value = "isolated";
  flushSync(() => select.dispatchEvent(new Event("change", { bubbles: true })));
  expect(links()).toHaveLength(1);
  expect(nodes()[0].textContent).toContain("T6");
  expect(open).not.toHaveBeenCalled();
});

it.each([true, false])("marks uncertain data unknown and avoids an inferred wait (stale = %s)", stale => {
  show([task(1, { conflict: !stale }), task(2, { dependencies: ["id1"], blockers: ["id1"], status: "queued" })], stale);
  expect(nodes().find(n => n.textContent.includes("T1"))?.textContent).toContain("Unknown");
  expect(links()[0].textContent).toContain("depends on");
  if (stale) expect(target.textContent).not.toContain("Running");
});

it("defaults to the list on narrow screens and keeps an explicit choice on resize", () => {
  let size: (width: number) => void;
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: (entries: { contentRect: { width: number } }[]) => void) {
      size = width => callback([{ contentRect: { width } }]);
    }
    observe() { size(375); }
    disconnect() {}
  });
  show([task(1), task(2, { reviewOf: "id1" })]);
  expect(button("List").getAttribute("aria-pressed")).toBe("true");
  expect(links()[0].textContent).toContain("reviews");
  flushSync(() => button("Graph").click());
  flushSync(() => size(340));
  expect(nodes()).toHaveLength(2);
  expect(open).not.toHaveBeenCalled();
});

it("bounds a large fan-in, pages the graph and list together and finds either endpoint", () => {
  const owners = Array.from({ length: 2000 }, (_, i) => task(i + 1));
  show([...owners, task(3000, { dependencies: owners.map(t => t.id) })]);
  expect(edges()).toHaveLength(8);
  expect(nodes()).toHaveLength(9);
  expect(links()).toHaveLength(8);
  flushSync(() => button("Next links").click());
  expect(links()[0].textContent).toContain("T9");
  flushSync(() => button("Filter").click());
  const input = target.querySelector("input")!;
  function search(text: string) {
    input.value = text;
    flushSync(() => input.dispatchEvent(new Event("input", { bubbles: true })));
  }
  search("t2000");
  expect(edges()).toHaveLength(1);
  expect(links()[0].textContent).toContain("T2000");
  search("Task 3000");
  expect(links()[0].textContent).toContain("T1");
  expect(links()).toHaveLength(8);
  search("No such task");
  expect(nodes()).toHaveLength(0);
  expect(target.textContent).toContain("No matches");
  expect(open).not.toHaveBeenCalled();
});
