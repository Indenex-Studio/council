import { mount, unmount } from "svelte";
import { expect, test, vi } from "vitest";
import Ask from "../src/views/Ask.svelte";
import { chat } from "../src/lib/chat.svelte";
import WorkerTimeline from "t22-worker";
import ProjectTimeline from "t22-project";
import { api } from "../src/lib/api.svelte";
import { PAGE } from "../src/lib/timeline.svelte";

test.each([
  ["project", ProjectTimeline, "projectChat", "p1", "c3"],
  ["worker", WorkerTimeline, "threadGet", "t2", "worker0"],
  ["ask", Ask, "chatGet", "ask", "ask0"],
  ["group", Ask, "chatGet", "group", "group0"],
])("Studio T22 expands bounded %s history on a T38 quote click", async (_, component, method, id, source) => {
  const [project] = await api.projectsList();
  const read = vi.spyOn(api, method);
  const reads = () => read.mock.calls.filter(([, limit]) => limit !== 0);
  if (component === Ask) await chat.open(id);
  const props = component === Ask ? {} : component === WorkerTimeline ? { id } : { project };
  const target = document.createElement("main");
  document.body.append(target);
  const { scrollIntoView, scrollTo } = HTMLElement.prototype;
  Object.assign(HTMLElement.prototype, { scrollIntoView: vi.fn(), scrollTo: vi.fn() });
  const view = mount(component, { target, props });
  try {
    const quote = () => target.querySelector('[data-item="latest"] [title="Jump to original message"]');
    await vi.waitFor(() => expect(quote()).toBeTruthy(), { timeout: 3000 });
    expect(reads()[0]).toEqual([id, PAGE]);
    expect(target.querySelectorAll("[data-item]")).toHaveLength(PAGE);
    expect(target.querySelector(`[data-item="${source}"]`)).toBeNull();
    quote().click();
    await vi.waitFor(() => expect(target.querySelector(`[data-item="${source}"].flash`)).toBeTruthy(), { timeout: 3000 });
    expect(reads().at(-1)).toEqual([id, undefined]);
    expect(target.querySelectorAll("[data-item]").length).toBeGreaterThan(PAGE * 2);
    expect(HTMLElement.prototype.scrollIntoView.mock.contexts.at(-1).dataset.item).toBe(source);
  } finally {
    await unmount(view);
    if (component === Ask) await chat.open(null);
    read.mockRestore();
    Object.assign(HTMLElement.prototype, { scrollIntoView, scrollTo });
    target.remove();
  }
});
