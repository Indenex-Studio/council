import type { Decision, Visual } from "../../api.svelte";
import type { Target } from "./annotations";

const formats: Record<string, string> = {
  "image/jpeg": "JPEG", "image/png": "PNG", "image/gif": "GIF", "image/webp": "WebP",
  "video/webm": "WebM", "video/quicktime": "MOV", "video/mp4": "MP4",
  "model/gltf-binary": "GLB", "model/fbx": "FBX",
};
export const format = (v: Visual) => Object.hasOwn(formats, v.mime) ? formats[v.mime] : "Unsupported";
export const kind = (v: Visual) => format(v) === "Unsupported" ? null : v.mime.split("/")[0];
export const title = (v: Visual) => v.caption.trim() || v.file;
export const short = (id: string) => id.slice(0, 8);
export const label = (v: Visual) => title(v) + " · " + short(v.id);
export function comparable(a: Visual, b: Visual) {
  return a.project_id === b.project_id && a.id !== b.id && kind(a) === kind(b) && ["video", "image"].includes(kind(b) ?? "");
}

export interface Revision {
  project_id: string;
  visual_id: string;
  created_at: number;
  mime: string;
  commit: string | null;
}
export function revision(v: Visual, commit: string | null = null): Revision {
  return { project_id: v.project_id, visual_id: v.id, mime: v.mime, created_at: v.created_at, commit };
}
/** The "before" this media was shared with, if it is still here to compare. */
export function paired(v: Visual | undefined, list: Visual[] | null): Revision | null {
  const before = v?.before_id ? list?.find(x => x.id === v.before_id) : undefined;
  return v && before && comparable(before, v) ? revision(before) : null;
}
// Outside a sign-off, including the regular project gallery, the visual ID alone identifies
// the upload. Never infer a commit from other work in the same thread.
export function signoffs(decisions: Decision[], v: Visual) {
  return decisions.filter(d => d.project_id === v.project_id && !d.answer && !d.concept_only &&
    d.signoff_for && d.images?.includes(v.id) && d.signoff_sha && /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/.test(d.signoff_sha));
}

export function status(ref: Revision, list: Visual[] | null, decisions: Decision[]) {
  if (!list) return "unknown";
  const v = list.find(item => item.project_id === ref.project_id && item.id === ref.visual_id);
  if (!v) return "missing";
  if (v.mime !== ref.mime || v.created_at !== ref.created_at ||
    (ref.commit !== null && !signoffs(decisions, v).some(d => d.signoff_sha === ref.commit))) return "stale";
  return kind(v) ? "current" : "unsupported";
}

export function key(ref: Revision) {
  return JSON.stringify([ref.project_id, ref.visual_id, ref.mime, ref.created_at, ref.commit]);
}
export function sameTarget(a: Target, b: Target) {
  return key(a) === key(b) && a.width === b.width && a.height === b.height;
}

export function canSeek(seconds: number, duration: number) {
  return Number.isFinite(duration) && duration > 0 && Number.isFinite(seconds) && seconds >= 0 && seconds < duration;
}
