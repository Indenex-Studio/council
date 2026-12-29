import { build, type Rollup } from "vite";
import { expect, test } from "vitest";

// What the app downloads and runs before it can draw anything. Big libraries only some previews need
// must stay out of it. This checks the real production build rather than a time, so it can't be flaky.
test("the startup script leaves preview libraries for when they are needed", async () => {
  const root = decodeURIComponent(new URL("../..", import.meta.url).pathname);
  const built = await build({ root, logLevel: "silent", build: { write: false } }) as Rollup.RollupOutput;
  const chunks = new Map(built.output.flatMap(o => o.type === "chunk" ? [[o.fileName, o] as const] : []));
  const entry = [...chunks.values()].filter(c => c.isEntry);
  expect(entry).toHaveLength(1);

  // A set grows while it is walked, so this follows static imports all the way.
  const startup = new Set([entry[0].fileName]);
  for (const name of startup) for (const next of chunks.get(name)?.imports ?? []) startup.add(next);
  const modules = (names: Iterable<string>) => [...names].flatMap(name => chunks.get(name)?.moduleIds ?? []);
  const atStart = modules(startup);
  const later = modules([...chunks.keys()].filter(name => !startup.has(name)));

  expect(atStart.some(id => id.endsWith("/src/App.svelte"))).toBe(true);
  for (const library of ["highlight.js", "three"]) {
    const own = (id: string) => id.includes(`/node_modules/${library}/`);
    expect(atStart.filter(own), `${library} is loaded at startup`).toEqual([]);
    expect(later.some(own), `${library} is no longer in the build; update this test`).toBe(true);
  }
}, 60_000);
