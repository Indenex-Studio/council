// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { Project } from "../../lib/api.svelte";
import DesignTab from "./DesignTab.svelte";

const sources = import.meta.glob<string>("/src/**/*.{ts,svelte}", { query: "?raw", import: "default", eager: true });
let shown: ReturnType<typeof mount> | undefined;
afterEach(() => { if (shown) void unmount(shown); shown = undefined; document.body.innerHTML = ""; });

/** Every file that loads together with this one. Types and import() don't count. */
function loadedWith(start: string): Set<string> {
  const seen = new Set<string>(), todo = [start];
  for (let file = todo.pop(); file; file = todo.pop()) {
    if (seen.has(file)) continue;
    seen.add(file);
    for (const [, what, from] of sources[file].matchAll(/^\s*(?:import|export)\s+([^;"']*?from\s*)?["'](\.[^"']+)["']/gm)) {
      if (what?.startsWith("type ")) continue;
      const path = new URL(from, "file://" + file).pathname;
      const found = [path, path + ".ts", path + "/index.ts"].find(p => p in sources);
      if (found) todo.push(found);
    }
  }
  return seen;
}
it("isn't part of what Council loads at the start", () => {
  const start = loadedWith("/src/main.ts");
  expect(start).toContain("/src/App.svelte");
  expect(start).toContain("/src/views/ProjectForm.svelte");
  expect([...start].filter(f => f.includes("/design/")).sort()).toEqual(["/src/lib/design/enabled.svelte.ts",
    // The feature list reads the plan and links to it.
    "/src/lib/design/openPlan.svelte.ts", "/src/lib/design/plan.ts", "/src/views/design/DesignTab.svelte"]);
});
it("says when the studio couldn't be loaded, and tries again", async () => {
  const load = vi.fn().mockRejectedValue(new Error("gone"));
  shown = mount(DesignTab, { target: document.body, props: { project: { id: "p", name: "Sample" } as Project, load } });
  await new Promise(done => setTimeout(done, 10));
  flushSync();
  expect(document.querySelector("[role=alert]")!.textContent).toContain("couldn't be loaded");
  document.querySelector("button")!.click();
  flushSync();
  expect(load).toHaveBeenCalledTimes(2);
  expect(document.querySelector("[role=status]")).not.toBeNull();
});
