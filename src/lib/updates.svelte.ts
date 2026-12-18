// The app's own update check (Rust side: updater.rs). Nothing here involves a coordinator or worker.
import { api, onEvent, type UpdateStatus } from "./api.svelte";

class Updates {
  status = $state<UpdateStatus | null>(null);
  dismissed = $state<string | null>(null);
  busy = $state(false);
  error = $state<string | null>(null);

  async load() {
    try {
      this.status = await api.updateStatus();
    } catch {}
    void onEvent<UpdateStatus>("update-status", (s) => (this.status = s));
  }
  async checkNow() {
    this.error = null;
    this.busy = true;
    try {
      this.status = await api.updateCheck();
      this.dismissed = null;
    } catch (e) {
      this.error = String(e);
    } finally {
      this.busy = false;
    }
  }
  async install() {
    this.error = null;
    this.busy = true;
    try {
      await api.updateInstall(); // restarts the app on success
    } catch (e) {
      this.error = String(e);
      this.busy = false;
    }
  }
}

export const updates = new Updates();
