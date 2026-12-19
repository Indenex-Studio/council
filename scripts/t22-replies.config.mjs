// Isolated in-memory overlay. Never switch the checkout or edit the T22 tree.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const revision = "d35c891f769c075915655207570e0ae84b0dafe0";
const sources = new Map();
for (const path of ["lib/timeline.svelte.ts", "lib/historyCache.ts", "lib/api.svelte.ts", "lib/devmock.ts", "views/ProjectTimeline.svelte"]) {
  let code = execFileSync("git", ["show", revision + ":src/" + path], { encoding: "utf8" });
  // Add fixture rows before T22 applies its own limit, revision and cache logic.
  if (path === "lib/devmock.ts") code = code.replace("        ]),\n        decisions: mockDecisions", `
          ...Array.from({length: 85}, (_, n) => item("f" + n, "user", "You", "History " + n, {thread_id: "c1"})),
          item("latest", "user", "You", "Follow up", {thread_id: "c1", data: {
            reply: {id: "c3", label: "Claude", excerpt: "Started two workers"}
          }}),
        ]),
        decisions: mockDecisions`);
  // T22 owns navigation. Insert only the T38 bubble into its existing markup.
  if (path === "views/ProjectTimeline.svelte") code = code
    .replace('import JumpNav', 'import QuotedMessage from "../lib/QuotedMessage.svelte";\n  import JumpNav')
    .replace('{#if i.data?.images?.length}', '<QuotedMessage quote={i.data?.reply} {scroller} />{#if i.data?.images?.length}');
  sources.set(resolve("src", path), code);
}

export default defineConfig({
  plugins: [{
    name: "studio-t22-fixture",
    enforce: "pre",
    resolveId(id) {
      // Vitest may re-resolve a cached root-relative module URL on later runs.
      if (id.startsWith("/src/") && sources.has(resolve("." + id))) return resolve("." + id);
      if (id === "t22-project") return resolve("src/views/ProjectTimeline.svelte");
      if (id.endsWith("/timeline.svelte")) return resolve("src/lib/timeline.svelte.ts");
      if (id.endsWith("/historyCache")) return resolve("src/lib/historyCache.ts");
    },
    load(id) { return sources.get(id); },
  }, svelte()],
  resolve: { conditions: ["browser"] },
  test: { cache: false, include: ["scripts/t22-replies.integration.mjs"], environment: "jsdom" },
});
