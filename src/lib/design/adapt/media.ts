// Pictures and videos. Only the path speaks for them, unless a records file says more.
import type { Media, StoredFile } from "../types";
import { words } from "./check";

const FOLDERS: [RegExp, Media["role"]][] = [[/^screen-?shots?$/, "screenshot"], [/^game-?play$/, "gameplay"], [/^animations?$/, "animation"], [/^models?$/, "model"]];
const role = (path: string): Media["role"] => {
  const parts = path.toLowerCase().split("/"), file = parts.pop()!;
  for (const p of parts.reverse()) for (const [test, name] of FOLDERS) if (test.test(p)) return name;
  // In a file name, "model" may be part of the subject. The other two aren't.
  return /(^|[-_ .])screen-?shot/.test(file) ? "screenshot" : /(^|[-_ .])game-?play([-_ .]|$)/.test(file) ? "gameplay" : "concept";
};
const VERSION = /^(.+?)[-_ .](?:v|ver|version|rev)[-_ .]?(\d{1,4})$/i;

export const mediaStem = (path: string) => path.replace(/^.*\//, "").replace(/\.[^.]+$/, "");
/** The name without its version, to compare with record titles. */
export const mediaSubject = (path: string) => { const s = mediaStem(path); return words(VERSION.exec(s)?.[1] ?? s).toLowerCase(); };

export function toMedia(files: StoredFile[]): Media[] {
  const out: Media[] = [];
  const series = new Map<string, { version: number; media: Media }[]>();
  for (const f of files) {
    if (f.kind !== "image" && f.kind !== "video") continue;
    const name = mediaStem(f.path), v = VERSION.exec(name);
    const media: Media = { id: f.path, title: words(name) || f.path, path: f.path, kind: f.kind, role: role(f.path), sha256: f.sha256, bytes: f.bytes };
    out.push(media);
    const key = JSON.stringify([f.kind, f.path.slice(0, f.path.length - f.path.replace(/^.*\//, "").length), (v?.[1] ?? name).toLowerCase()]);
    series.set(key, [...series.get(key) ?? [], { version: v ? +v[2] : 0, media }]);
  }
  for (const s of series.values()) {
    s.sort((a, b) => a.version - b.version);
    for (let i = 1; i < s.length; i++) if (s[i].version > s[i - 1].version) s[i].media.compareWith = s[i - 1].media.id;
  }
  return out;
}
