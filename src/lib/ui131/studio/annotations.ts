// T625 owns the storage and validation. Only link the real module when present in this build.
// Until it lands, previews and comparison remain available without a second draft format.
import type { Visual } from "../../api.svelte";

export interface Size { width: number; height: number }
export interface Point { x: number; y: number }
export type Shape = Point & ({ kind: "point" } | ({ kind: "rect" } & Size));
export interface Target extends Size {
  project_id: string;
  visual_id: string;
  mime: string;
  created_at: number;
  commit: string | null;
}
export interface Note { id: string; text: string; time: number | null; shape: Shape; sent_at?: number }
export interface DraftView {
  target: Target;
  notes: readonly Note[];
  canUndo: boolean;
  saved: boolean;
  stale: boolean;
  problem: "unavailable" | "unreadable" | "full" | "conflict" | null;
}
export interface Draft {
  view: DraftView;
  subscribe(run: (view: DraftView) => void): () => void;
  add(note: Omit<Note, "id">): string;
  update(id: string, patch: Partial<Pick<Note, "shape" | "text">>): void;
  markSent(sent: readonly Pick<Note, "id" | "text" | "shape">[]): void;
  remove(id: string): void;
  undo(): boolean;
  discard(): void;
  retry(): boolean;
  resolve(choice: "stored" | "mine"): void;
}
interface Annotations {
  bindVisual(projectId: string, visual: Visual, size: Size, commit: string | null): Target;
  openDraft(target: Target): Draft;
  mediaState(target: Target, list: readonly Visual[] | null, now: { commit: string | null; size?: Size; loadFailed?: boolean }): "current" | "stale" | "unknown" | "unavailable";
  listDrafts(projectId: string): {
    drafts: { target: Target; notes: number; unsent: number; saved: boolean; canUndo: boolean }[];
    unreadable: string[];
    available: boolean;
  };
  discardUnreadable(projectId: string, key: string): void;
  toMedia(point: Point, element: Point & Size, media: Size): Point | null;
  toView(shape: Shape, element: Point & Size, media: Size): (Point & Size) | null;
}
const modules = import.meta.glob<Annotations>("../annotations/index.ts", { eager: true });
export const annotations: Annotations | undefined = modules["../annotations/index.ts"];
