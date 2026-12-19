// Shared bits for the Knowledge view and the "Save to Knowledge" buttons.
import { api } from "./api.svelte";

export const KINDS = ["decision", "design", "work", "review", "signoff", "note", "summary", "doc"] as const;

const INFO: Record<string, { label: string; one: string; color: string }> = {
  decision: { label: "Decisions", one: "Decision", color: "var(--accent)" },
  design: { label: "Design", one: "Design", color: "var(--kind-design)" },
  work: { label: "Work done", one: "Work", color: "var(--ok)" },
  review: { label: "Reviews", one: "Review", color: "var(--warn)" },
  signoff: { label: "Sign-offs", one: "Sign-off", color: "var(--kind-signoff)" },
  note: { label: "Notes", one: "Note", color: "var(--kind-note)" },
  summary: { label: "Summaries", one: "Summary", color: "var(--claude)" },
  doc: { label: "Docs", one: "Doc", color: "var(--codex)" },
};

export function kindInfo(k: string) {
  return INFO[k] ?? { label: k, one: k, color: "var(--muted)" };
}

/** Plain-text start of a Markdown body for a card. */
export function preview(md: string, n: number): string {
  const s = md
    .replace(/^\s*#{1,6}\s[^\n]*\n/, "") // the section heading is already the title
    .replace(/```[\s\S]*?```/g, " [code] ")
    .replace(/!\[[^\]]*\]\([^)]*\)/g, "")
    .replace(/\[([^\]]+)\]\([^)]*\)/g, "$1")
    .replace(/^#+\s*/gm, "")
    .replace(/[*_`>|]/g, "")
    .replace(/\s+/g, " ")
    .trim();
  return s.length > n ? s.slice(0, n - 1).trimEnd() + "…" : s;
}

export function ago(ms: number): string {
  const d = (Date.now() - ms) / 1000;
  if (d < 60) return "just now";
  if (d < 3600) return `${Math.floor(d / 60)}m ago`;
  if (d < 86400) return `${Math.floor(d / 3600)}h ago`;
  if (d < 86400 * 30) return `${Math.floor(d / 86400)}d ago`;
  return new Date(ms).toLocaleDateString();
}

/** A title from a message: its first heading, else its first line, kept short. */
export function titleFrom(text: string): string {
  const h = text.match(/^#{1,3}\s+(.+)$/m)?.[1];
  const line = (h ?? text.split("\n").find((l) => l.trim()) ?? "Saved message").replace(/[*_`#>]/g, "").trim();
  return line.length > 90 ? line.slice(0, 89).trimEnd() + "…" : line;
}

/** Save a chat message or summary into a project's Knowledge. */
export function saveMessage(projectId: string, text: string, kind: "note" | "summary", sourceKind: "thread" | "chat", sourceId: string | null, generation?: number) {
  // A placeholder title now; Council writes a proper one a few seconds later.
  return api.knowledgeSave({ project_id: projectId, kind, title: titleFrom(text), body: text, source_kind: sourceKind, source_id: sourceId, auto_title: true }, generation);
}

/** Put a message on a project's parking lot ("Park"). */
export function parkMessage(projectId: string, text: string, source: { kind: "thread" | "chat"; id: string; item: string }, generation?: number) {
  const body = text.trim();
  // The message goes in as the detail for now; Council writes a title and a short detail from it.
  const detail = body.length > 4000 ? body.slice(0, 3999) + "…" : body;
  return api.parkedAdd(projectId, titleFrom(body), detail, source, true, generation);
}
