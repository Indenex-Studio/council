// Which projects show the Design tab. Off until a person turns it on in the project's settings.
import { api, onEvent } from "../api.svelte";
import type { DesignState, Snapshot } from "./types";

class DesignEnabled {
  on = $state<Record<string, boolean>>({});
  private asked = new Set<string>();
  private listening = false;

  async load(projectId: string) {
    if (!this.listening) {
      this.listening = true;
      void onEvent<{ project_id: string }>("design-changed", p => { if (this.asked.has(p.project_id)) { this.asked.delete(p.project_id); void this.load(p.project_id); } });
    }
    if (this.asked.has(projectId)) return;
    this.asked.add(projectId);
    try { this.on[projectId] = !!(await api.designGet(projectId))?.enabled; }
    catch { this.asked.delete(projectId); }
  }
  async set(projectId: string, enabled: boolean) {
    this.on[projectId] = (await api.designEnable(projectId, enabled)).enabled;
    this.asked.add(projectId);
  }
}
export const designEnabled = new DesignEnabled();

/** Where this computer keeps drafts, the last import folder and the reader's place in a project's studio. */
export const memoryKey = (project: string) => "council.design." + project;
/** What a closed studio had open, so that it is there at once when somebody comes back. A studio always looks for changes
 *  when it opens. Only the last few, because one can hold thousands of records. */
const kept = new Map<string, { state: DesignState; snapshot: Snapshot }>();
const KEEP = 3;
export const keptStudio = (project: string) => kept.get(project);
export function keepStudio(project: string, open: { state: DesignState; snapshot: Snapshot } | null) {
  kept.delete(project);
  if (open) kept.set(project, open);
  if (kept.size > KEEP) kept.delete(kept.keys().next().value!);
}
/** After a project is deleted, here or in another window. */
export function forgetStudio(project: string) { kept.delete(project); try { localStorage.removeItem(memoryKey(project)); } catch { /* Nothing was kept. */ } }
