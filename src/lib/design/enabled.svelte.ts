// Which projects show the Design tab. Off until a person turns it on in the project's settings.
import { api, onEvent } from "../api.svelte";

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
