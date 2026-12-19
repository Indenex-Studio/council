// Isolated in-memory overlay. Never switch the checkout or edit the T22 tree.
import { execFileSync } from "node:child_process";
import { resolve } from "node:path";
import { defineConfig } from "vitest/config";
import { svelte } from "@sveltejs/vite-plugin-svelte";

const revision = "1bc7f7db0d751a645616b79bcceb4467868ea776";
const sources = new Map();
for (const path of ["lib/timeline.svelte.ts", "lib/historyCache.ts", "lib/api.svelte.ts", "lib/devmock.ts", "views/ProjectTimeline.svelte",
  "views/WorkerTimeline.svelte", "lib/chat.svelte.ts", "lib/voice.svelte.ts", "views/Ask.svelte", "views/GroupChat.svelte"]) {
  let code = execFileSync("git", ["show", revision + ":src/" + path], { encoding: "utf8" });
  // Add fixture rows before T22 applies its own limit, revision and cache logic.
  if (path === "lib/devmock.ts") code = code.replace("        ]),\n        decisions: mockDecisions", `
          ...Array.from({length: 85}, (_, n) => item("f" + n, "user", "You", "History " + n, {thread_id: "c1"})),
          item("latest", "user", "You", "Follow up", {thread_id: "c1", data: {
            reply: {id: "c3", label: "Claude", excerpt: "Started two workers"}
          }}),
        ]),
        decisions: mockDecisions`);
  if (path === "lib/devmock.ts") code += `
    for (const kind of ["worker", "ask", "group"]) {
      if (kind !== "worker") chats.push({id: kind, project_id: null, kind, title: kind, created_at: 0, updated_at: 0});
      for (let n = 0; n < 87; n++) {
        const id = n === 86 ? "latest" : kind + n;
        const text = n ? "History " + n : "Original";
        const reply = n === 86 ? {id: kind + "0", label: "You", excerpt: "Original"} : null;
        if (kind === "worker") mockItems.push(item(id, "user", "You", text, {thread_id: "t2", data: {reply}}));
        else messages.push({id, chat_id: kind, seat_id: null, speaker: "user", text, label: "You",
          status: "done", elapsed_ms: null, error: null, exchange: n, created_at: n, reply});
      }
    }
  `;
  // T22 owns navigation. Insert only the T38 bubble into its existing markup.
  if (path.startsWith("views/")) code = code
    .replace('import JumpNav', 'import QuotedMessage from "../lib/QuotedMessage.svelte";\n  import JumpNav')
    .replace('<div class="user" data-item={i.id}>', '$&<QuotedMessage quote={i.data?.reply} {scroller} />')
    .replace('<Markdown text={ex.user.text} />', '<QuotedMessage quote={ex.user.reply} {scroller} />$&')
    .replace('<Markdown text={m.text} />', '<QuotedMessage quote={m.reply} {scroller} />$&');
  sources.set(resolve("src", path), code);
}

export default defineConfig({
  plugins: [{
    name: "studio-t22-fixture",
    enforce: "pre",
    resolveId(id) {
      // Vitest may re-resolve a cached root-relative module URL on later runs.
      if (id.startsWith("/src/") && sources.has(resolve("." + id))) return resolve("." + id);
      if (id === "t22-worker") return resolve("src/views/WorkerTimeline.svelte");
      if (id === "t22-project") return resolve("src/views/ProjectTimeline.svelte");
      if (id.endsWith("/timeline.svelte")) return resolve("src/lib/timeline.svelte.ts");
      if (id.endsWith("/historyCache")) return resolve("src/lib/historyCache.ts");
    },
    load(id) { return sources.get(id); },
  // Git-backed views have no physical CSS module for a warm Vite cache.
  }, svelte({ emitCss: false })],
  resolve: { conditions: ["browser"] },
  test: { cache: false, include: ["scripts/t22-replies.integration.mjs"], environment: "jsdom" },
});
