import { mount, unmount } from "svelte";
import { expect, test, vi } from "vitest";
import ProjectTimeline from "t22-project";
import { api } from "../src/lib/api.svelte";
import { PAGE } from "../src/lib/timeline.svelte";

test("Studio T22 expands its bounded project timeline on a T38 quote click", async () => {
  const [project] = await api.projectsList();
  const read = vi.spyOn(api, "projectChat");
  const target = document.createElement("main");
  document.body.append(target);
  const { scrollIntoView, scrollTo } = HTMLElement.prototype;
  Object.assign(HTMLElement.prototype, { scrollIntoView: vi.fn(), scrollTo: vi.fn() });
  const view = mount(ProjectTimeline, { target, props: { project } });
  try {
    const quote = () => target.querySelector('[data-item="latest"] [title="Jump to original message"]');
    await vi.waitFor(() => expect(quote()).toBeTruthy(), { timeout: 3000 });
    expect(read.mock.calls[0]).toEqual(["p1", PAGE]);
    expect(target.querySelectorAll("[data-item]")).toHaveLength(PAGE);
    expect(target.querySelector('[data-item="c3"]')).toBeNull();
    quote().click();
    await vi.waitFor(() => expect(target.querySelector('[data-item="c3"].flash')).toBeTruthy(), { timeout: 3000 });
    expect(read.mock.calls.at(-1)).toEqual(["p1", undefined]);
    expect(target.querySelectorAll("[data-item]").length).toBeGreaterThan(PAGE * 2);
    expect(HTMLElement.prototype.scrollIntoView.mock.contexts.at(-1).dataset.item).toBe("c3");
  } finally {
    await unmount(view);
    read.mockRestore();
    Object.assign(HTMLElement.prototype, { scrollIntoView, scrollTo });
    target.remove();
  }
});
