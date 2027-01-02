// The Council assistant: one chat beside all projects. It runs on the project chat's machinery with a
// project of its own, which `projects.list` leaves out (src-tauri/src/assistant.rs).
import { api, onEvent, type Project } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

/** As in src-tauri/src/assistant.rs. */
const ID = "00000000-0000-4000-8000-00000a551574";

/** Whether it made this entry or idea, whose source is then its chat and not one of the project's. */
export const madeIt = (x: { by_label: string; source_kind: string | null }) => x.source_kind === "thread" && x.by_label === "Assistant";

class Assistant {
  project = $state.raw<Project | null>(null);
  error = $state<string | null>(null);
  private listening = false;
  private request = 0;

  /** It asked something and waits for the answer. */
  readonly waiting = $derived(projects.openDecisions.some(d => d.project_id === ID && d.answer == null));

  /** Shows its chat beside the open page. */
  show() {
    if (app.view.kind === "assistant") return;
    app.rightTab = "assistant";
    app.rightOpen = true;
  }

  /** Asked for when its page opens, so a Council that never uses it doesn't make one. */
  async load() {
    if (!this.listening) {
      this.listening = true;
      // Council can move it to another account, and another window can change its seat.
      void onEvent("projects-changed", () => void this.load());
    }
    const mine = ++this.request;
    try {
      const project = await api.assistantProject();
      if (mine !== this.request) return;
      this.project = project;
      this.error = null;
    } catch (e) {
      if (mine === this.request) this.error = String(e);
    }
  }
}
export const assistant = new Assistant();
