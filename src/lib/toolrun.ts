// Consecutive tool calls (commands, file reads, edits, searches, Council tools) shown as one
// collapsible "Working…" row with a summary, instead of a line per command.
import type { Item } from "./api.svelte";

export type Block = { id: string; item: Item; tools?: undefined } | { id: string; tools: Item[]; item?: undefined };

export function groupItems(items: Item[]): Block[] {
  const out: Block[] = [];
  for (const i of items) {
    const last = out.at(-1);
    if (i.kind === "tool") {
      if (last?.tools) last.tools.push(i);
      else out.push({ id: `run-${i.id}`, tools: [i] });
    } else out.push({ id: i.id, item: i });
  }
  return out;
}

const KIND: Record<string, [string, string]> = {
  command: ["ran", "command"],
  read: ["read", "file"],
  edit: ["edited", "file"],
  search: ["searched", "time"],
  mcp: ["used", "Council tool"],
};

export function summarize(tools: Item[]): string {
  const counts = new Map<string, number>();
  for (const t of tools) {
    const k = KIND[t.label] ? t.label : "other";
    counts.set(k, (counts.get(k) ?? 0) + 1);
  }
  const parts: string[] = [];
  for (const [k, n] of counts) {
    if (k === "other") parts.push(`${n} other step${n === 1 ? "" : "s"}`);
    else {
      const [verb, noun] = KIND[k];
      parts.push(k === "search" ? `${verb} ${n === 1 ? "once" : `${n} times`}` : `${verb} ${n} ${noun}${n === 1 ? "" : "s"}`);
    }
  }
  const failed = tools.filter((t) => t.status === "error").length;
  if (failed) parts.push(`${failed} failed`);
  const s = parts.join(", ");
  return s.charAt(0).toUpperCase() + s.slice(1);
}

/** A short, human line for what a step is doing ("git status", "reading build.yml"). */
export function stepLine(t: Item): string {
  const text = (t.text || "").replace(/^\/usr\/bin\/(ba)?sh -lc\s+/, "").replace(/^['"]|['"]$/g, "").trim();
  if (t.label === "read") return `Reading ${text.split("/").pop()}`;
  if (t.label === "edit") return `Editing ${text.split("/").pop()}`;
  if (t.label === "search") return `Searching ${text}`;
  if (t.label === "mcp") return text.replace(/^council\./, "Council: ");
  return text.length > 90 ? text.slice(0, 89) + "…" : text;
}
