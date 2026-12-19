// Run with Node 24 after npm ci. In-memory switch proxy, not Tauri IPC, layout or paint.
// Each run starts with four distinct projects and then switches repeatedly without delays.
import { DatabaseSync } from "node:sqlite";
import { JSDOM } from "jsdom";
import assert from "node:assert/strict";

globalThis.window = new JSDOM("").window;
const { renderMarkdown } = await import("../src/lib/markdown.ts");
const { groupItems } = await import("../src/lib/toolrun.ts");
const db = new DatabaseSync(":memory:");
db.exec(`
  CREATE TABLE thread_items(id, thread_id, kind, text, created_at);
  CREATE INDEX bythread ON thread_items(thread_id);
  CREATE INDEX bytime ON thread_items(thread_id, created_at);
`);
const add = db.prepare("INSERT INTO thread_items VALUES(?,?,?,?,?)");
for (let p = 0; p < 32; p++) {
  for (let i = 0; i < 1200; i++) {
    add.run(i, p * 2 + i % 2, ["user", "tool", "tool", "assistant"][i % 4],
      `**Project ${p}** step ${i}\n\nCheck the \`timeline\` for updates.`, i);
  }
}

for (const bounded of [false, true]) {
  const query = db.prepare("SELECT * FROM thread_items WHERE thread_id=? ORDER BY " +
    (bounded ? "created_at DESC, rowid DESC LIMIT 41" : "rowid"));
  for (const [phase, ids] of [["cold", [0, 1, 2, 3]], ["warm", [0, 1, 0, 1, 0, 1]]]) {
    let fetch = 0, group = 0, total = 0;
    for (const p of ids) {
      const start = performance.now();
      const rows = [...query.all(2 * p), ...query.all(2 * p + 1)].sort((a, b) => a.created_at - b.created_at);
      const items = JSON.parse(JSON.stringify(bounded ? rows.slice(-40) : rows));
      const fetched = performance.now();
      const blocks = groupItems(items);
      // The old ToolRun active expression grouped the whole array once per tool block.
      if (!bounded) for (const b of blocks) if (b.tools) groupItems(items);
      const grouped = performance.now();
      window.document.body.innerHTML = blocks.map(b => b.item ? renderMarkdown(b.item.text, bounded) : "").join("");
      assert(window.document.body.textContent.includes(`Project ${p} step 1199`));
      fetch += fetched - start;
      group += grouped - fetched;
      total += performance.now() - start;
    }
    const mean = ms => (ms / ids.length).toFixed(2);
    console.log(bounded ? "window" : "baseline", phase, "mean ms", {
      fetchAndJSON: mean(fetch), grouping: mean(group), throughDOM: mean(total),
    });
  }
}
db.close();
window.close();
