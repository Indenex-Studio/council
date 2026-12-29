// Browsing pictures: which belong together, zooming, and stepping through a video.
import { isOutdated, SCOPES, VERDICTS, type PictureState } from "./decisions";
import type { DesignRecord, Media, Snapshot, Verdict } from "./types";

export const ROLES: Record<Media["role"], string> = { concept: "Concept art", model: "Model", animation: "Animation", screenshot: "Screenshot", gameplay: "Gameplay" };
export const isGame = (m: Media) => m.role !== "concept";
export const shortHash = (sha: string) => sha.slice(0, 10);
export const size = (bytes: number) => bytes < 1000 ? `${bytes} bytes` : bytes < 1e6 ? `${Math.round(bytes / 1000)} KB` : `${(bytes / 1e6).toFixed(1)} MB`;

export type Mark = Verdict | "changed" | "none";
export const MARKS: Record<Mark, string> = { none: "Not judged", changed: "New version, look again", ...VERDICTS };
export const mark = (s: PictureState): Mark => isOutdated(s) ? "changed" : s.latest?.verdict ?? "none";
/** Always names the scope, so that an approved concept never reads as an approved result. */
export const markText = (s: PictureState) => isOutdated(s) || !s.latest ? MARKS[mark(s)] : `${SCOPES[s.latest.scope]}: ${VERDICTS[s.latest.verdict].toLowerCase()}`;

/** The records each picture shows. Either side may state the link. */
export function usage(snapshot: Snapshot): Map<string, DesignRecord[]> {
  const byId = new Map(snapshot.records.map(r => [r.id, r]));
  const sets = new Map(snapshot.media.map(m => [m.id, new Set(m.records?.flatMap(id => byId.get(id) ?? []))]));
  for (const r of snapshot.records) for (const id of r.media ?? []) sets.get(id)?.add(r);
  return new Map([...sets].map(([id, set]) => [id, [...set]]));
}
export interface MediaFilter { role?: Media["role"] | "game" | ""; item?: string; mark?: Mark | "waiting" | ""; text?: string }
export function filterMedia(media: Media[], f: MediaFilter, used: Map<string, DesignRecord[]>, markOf: (m: Media) => Mark): Media[] {
  const words = (f.text ?? "").toLocaleLowerCase().split(/\s+/).filter(Boolean);
  return media.filter(m => {
    if (f.role && (f.role === "game" ? !isGame(m) : m.role !== f.role)) return false;
    const records = used.get(m.id) ?? [];
    if (f.item && !records.some(r => r.id === f.item)) return false;
    if (f.mark) { const k = markOf(m); if (f.mark === "waiting" ? !["none", "changed", "defer"].includes(k) : k !== f.mark) return false; }
    if (!words.length) return true;
    const text = [m.id, m.title, m.origin, ROLES[m.role], ...records.map(r => r.title)].join(" ").toLocaleLowerCase();
    return words.every(w => text.includes(w));
  });
}

/** All versions of one picture as the files link them (`compareWith` names the one before), oldest first. */
export function versions(media: Media, all: Media[]): Media[] {
  const byId = new Map(all.map(m => [m.id, m])), seen = new Set([media.id]), before: Media[] = [], after: Media[] = [];
  for (let m = byId.get(media.compareWith ?? ""); m && !seen.has(m.id); m = byId.get(m.compareWith ?? "")) { seen.add(m.id); before.unshift(m); }
  const next = (id: string) => all.find(m => m.compareWith === id && !seen.has(m.id));
  for (let m = next(media.id); m; m = next(m.id)) { seen.add(m.id); after.push(m); }
  return [...before, media, ...after];
}
/** Art and evidence from the game for the same item. Either list may be empty, which the page says. */
export function beside(record: DesignRecord, media: Media[], used: Map<string, DesignRecord[]>) {
  const own = media.filter(m => used.get(m.id)?.includes(record));
  return { concept: own.filter(m => !isGame(m)), game: own.filter(isGame) };
}

// ---- zoom. `x` and `y` move the picture in stage pixels from its centred position.
export interface Zoom { scale: number; x: number; y: number }
export const FIT: Zoom = { scale: 1, x: 0, y: 0 };
export const MAX_ZOOM = 12;
/** Keeps the picture on the stage. */
export function clampZoom(z: Zoom, width: number, height: number): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale)), mx = width * (scale - 1) / 2, my = height * (scale - 1) / 2;
  const within = (v: number, m: number) => Math.min(m, Math.max(-m, v)) || 0;
  return { scale, x: within(z.x, mx), y: within(z.y, my) };
}
/** Zooms so that the point under the pointer (from the stage's centre) stays there. */
export function zoomAt(z: Zoom, factor: number, px: number, py: number, width: number, height: number): Zoom {
  const scale = Math.min(MAX_ZOOM, Math.max(1, z.scale * factor)), k = scale / z.scale;
  return clampZoom({ scale, x: px - (px - z.x) * k, y: py - (py - z.y) * k }, width, height);
}

// ---- video
export const FRAME_GUESS = 1 / 30;
/** The length of a frame from the times of frames that were shown. Undefined when there are too few. */
export function frameLength(times: number[]): number | undefined {
  const steps = times.slice(1).map((t, i) => t - times[i]).filter(d => d > 0.001 && d < 0.5).sort((a, b) => a - b);
  // Players skip frames, never add some. So the shorter steps are the true ones.
  return steps.length < 5 ? undefined : steps[Math.floor(steps.length / 4)];
}
/** Where to seek for the next or previous frame. `start` is when the shown frame begins, if the player says so:
 *  then the middle of its neighbour is meant, as a time on the edge may still show the one before. Counted from
 *  the shown frame, not from zero, so that a slightly wrong frame length doesn't add up in a long video. */
export function stepFrame(time: number, start: number | undefined, direction: 1 | -1, frame: number, duration: number): number {
  const known = start !== undefined && Math.abs(time - start) <= frame * 1.5;
  const to = known ? start + frame * (direction > 0 ? 1.5 : -0.5) : time + direction * frame;
  return Math.max(0, Math.min(duration - 0.001, to));
}
