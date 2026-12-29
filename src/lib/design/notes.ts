// Notes as a file of their own, and small summaries for the overview.
import { save } from "@tauri-apps/plugin-dialog";
import { api, inTauri } from "../api.svelte";
import type { DesignRecord, Entry, Media, Snapshot } from "./types";

type Note = Entry<"note">;
export interface ExportInfo { project: string; label: string; revision: string; title: (id: string) => string; at?: Date }
export const clock = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

/** Every note, grouped by what it is about. Quoted, so that Markdown inside a note can't change the outline. */
export function notesMarkdown(notes: Note[], info: ExportInfo): string {
  const bySubject = new Map<string, Note[]>();
  for (const n of [...notes].sort((a, b) => a.created_at - b.created_at)) {
    const key = n.subject ?? "";
    const list = bySubject.get(key);
    if (list) list.push(n); else bySubject.set(key, [n]);
  }
  const line = (s: string) => s.replace(/\s+/g, " ").trim();
  const out = [`# Design notes: ${line(info.project)}`, "", `Saved ${(info.at ?? new Date()).toISOString().slice(0, 10)} from ${line(info.label)} (${info.revision}).`];
  for (const [id, list] of [...bySubject].map(([id, l]) => [id, l] as const).sort((a, b) => info.title(a[0]).localeCompare(info.title(b[0])))) {
    out.push("", `## ${id ? line(info.title(id)) : "General"}`, ...(id ? ["", `ID: \`${id.replace(/`/g, "'")}\``] : []));
    for (const n of list) {
      const when = n.data.at === undefined ? "" : `, at ${clock(n.data.at)}`;
      out.push("", `**${line(n.by)}, ${new Date(n.created_at).toISOString().slice(0, 10)}${when}** (version ${n.revision})`, "", ...n.data.text.split("\n").map(l => ("> " + l).trimEnd()));
    }
  }
  return out.join("\n") + "\n";
}
export function notesJson(notes: Note[], info: ExportInfo): string {
  return JSON.stringify({
    schema: 1, project: info.project, revision: info.revision, label: info.label, exported: (info.at ?? new Date()).toISOString(),
    notes: notes.map(n => ({ id: n.id, subject: n.subject, title: n.subject ? info.title(n.subject) : null, text: n.data.text, ...(n.data.at === undefined ? {} : { at: n.data.at }), by: n.by, revision: n.revision, created: new Date(n.created_at).toISOString(), updated: new Date(n.updated_at).toISOString() })),
  }, null, 2) + "\n";
}
/** Saves a text where the person chooses. Without the app it is a download. False: they closed the dialog. */
export async function saveText(name: string, text: string, type: string): Promise<boolean> {
  if (inTauri) {
    const path = await save({ defaultPath: name });
    if (path) await api.designExport(path, text);
    return !!path;
  }
  const link = document.createElement("a");
  link.href = URL.createObjectURL(new Blob([text], { type }));
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(link.href), 5000);
  return true;
}
export const fileName = (project: string, ext: string) => `${project.replace(/[^\p{L}\p{N}.-]+/gu, "-").replace(/^-+|-+$/g, "") || "design"}-notes.${ext}`;

/** What the files leave open, most common first. */
export function missingFacts(records: DesignRecord[]): { records: number; facts: { name: string; ids: string[] }[] } {
  const by = new Map<string, string[]>();
  let count = 0;
  for (const r of records) {
    if (r.missing?.length) count++;
    for (const m of r.missing ?? []) { const l = by.get(m); if (l) l.push(r.id); else by.set(m, [r.id]); }
  }
  return { records: count, facts: [...by].map(([name, ids]) => ({ name, ids })).sort((a, b) => b.ids.length - a.ids.length) };
}

/** A few pictures to open with: one for each subject, concept art first, no sketch that a later one replaces. */
export function showcase(s: Snapshot, count = 3): Media[] {
  const replaced = new Set(s.media.map(m => m.compareWith)), subjects = new Set<string>(), first: Media[] = [], rest: Media[] = [];
  for (const m of s.media) {
    if (m.kind !== "image" || replaced.has(m.id)) continue;
    const about = m.records?.[0];
    (m.role === "concept" && !(about && subjects.has(about)) ? first : rest).push(m);
    if (about) subjects.add(about);
  }
  return [...first, ...rest].slice(0, count);
}
