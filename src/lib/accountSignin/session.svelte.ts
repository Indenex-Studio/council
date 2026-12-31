// Runs the account sign-in: sends what the user did to the state model and turns
// each change into the backend call it asks for. One for the whole window.
import { api, isRemote, type Account, type BackendKind } from "../api.svelte";
import { app } from "../state.svelte";
import { createSignIn, reduceSignIn, stopNeeded, type SignInEvent, type SignInState } from "./model";

const SETTINGS = { view: "settings", projectId: null };

export class SignIn {
  state: SignInState = $state.raw(createSignIn(crypto.randomUUID(), SETTINGS, isRemote));
  /** The page opened but couldn't connect back, so opening it by hand won't help either. */
  private unreachable = false;
  private stopped: Promise<void> = Promise.resolve();

  /** A sign-in is under way, so no other can start. */
  get busy() {
    return !["choosing", "ended", "saved"].includes(this.state.phase);
  }

  add(kind: BackendKind) {
    this.send({ type: "provider_chosen", kind });
    this.send({ type: "start_requested" });
  }
  /** Only selects it. Replacing a sign-in is confirmed first. */
  reconnect(account: Account) {
    this.send({ type: "reconnect_chosen", account });
  }
  terminal(attemptId: string, unreachable: boolean) {
    this.unreachable = unreachable;
    this.send({ type: "terminal_requested", attemptId });
  }
  /** Codex can't show that a sign-in from a terminal is new, but a reply shows that it works. */
  async testInstead(attemptId: string, accountId: string) {
    this.send({ type: "cancel_requested", attemptId });
    await this.stopped;
    if (this.state.phase !== "ended" || this.state.attempt.id !== attemptId) return;
    this.send({ type: "dismissed", attemptId });
    await app.runTest(accountId);
  }
  opened() {
    this.send({ type: "context_changed", context: SETTINGS });
  }
  left() {
    this.send({ type: "context_changed", context: { view: "elsewhere", projectId: null } });
  }

  send(e: SignInEvent) {
    const was = this.state;
    const now = reduceSignIn(was, e);
    if (now === was) return;
    this.state = now;
    const stop = stopNeeded(now);
    if (stop && e.type !== "stop_unconfirmed" && (stop !== stopNeeded(was) || e.type === "cancel_requested")) this.stopped = this.stop(stop);
    if (now.phase === "choosing") return;
    const id = now.attempt.id;
    if (now.phase === "starting") void this.start(id, now.attempt.target);
    else if (now.phase === "saving") void this.save(id, now.saves, now.name);
    else if (now.phase === "terminal" && !now.command) void this.toTerminal(id);
    else if (now.phase === "terminal" && now.checking) void this.check(id);
    // A finished or abandoned attempt can have changed what an account holds.
    else if (now.phase === "ended" || now.phase === "saved") void this.refresh();
  }

  private async start(attemptId: string, target: { kind: BackendKind; accountId?: string }) {
    try {
      const r = await api.signinStart(attemptId, target.kind, target.accountId ?? null);
      if (r.state === "failed") return this.send({ type: "start_failed", attemptId, reason: r.reason });
      if (r.state === "terminal") return this.send({ type: "terminal_ready", attemptId, command: r.command });
    } catch {
      return this.send({ type: "start_failed", attemptId, reason: "could_not_start" });
    }
    this.send({ type: "browser_waiting", attemptId });
    try {
      const end = await api.signinWait(attemptId);
      // Cancelled meanwhile: `stop` reports how it ended and what it left.
      if (stopNeeded(this.state) === attemptId) return;
      const { state: s } = this;
      const mine = s.phase !== "choosing" && s.attempt.id === attemptId ? s.phase : null;
      if (end.state === "checked") this.send({ type: "profile_checked", attemptId, check: end.check });
      else if (end.state === "timed_out") this.send({ type: "time_limit_reached", attemptId });
      else if (end.state === "stop_unconfirmed") this.send({ type: "stop_unconfirmed", attemptId });
      else if (mine === "waiting_for_browser") this.send({ type: "profile_checked", attemptId, check: { result: "could_not_check" } });
    } catch {
      // Cancelled and forgotten, which `stop` reports, or the profile couldn't be read.
      if (!stopNeeded(this.state)) this.send({ type: "profile_checked", attemptId, check: { result: "could_not_check" } });
    }
  }

  private async stop(attemptId: string) {
    const r = await api.signinCancel(attemptId).catch(() => null);
    this.send(r?.gone ? { type: "stopped", attemptId, left: r.left } : { type: "stop_unconfirmed", attemptId });
  }

  private async toTerminal(attemptId: string) {
    try {
      const command = await api.signinTerminal(attemptId, this.unreachable);
      this.send(command ? { type: "terminal_ready", attemptId, command } : { type: "stop_unconfirmed", attemptId });
    } catch {
      // It had just ended by itself: `start` reports how.
    }
  }

  private async check(attemptId: string) {
    const check = await api.signinCheck(attemptId).catch(() => ({ result: "could_not_check" }) as const);
    this.send({ type: "profile_checked", attemptId, check });
  }

  private async save(attemptId: string, save: number, name: string) {
    try {
      const r = await api.signinSave(attemptId, name);
      this.send(r.state === "saved" ? { type: "saved", attemptId, save, accountId: r.account_id } : { type: "save_failed", attemptId, save, reason: r.reason });
    } catch {
      this.send({ type: "save_failed", attemptId, save, reason: "could_not_save" });
    }
    // Also when the user left the view meanwhile.
    if (this.state.phase === "choosing") void this.refresh();
  }

  private async refresh() {
    await app.refreshAccounts().catch(() => {});
    void app.refreshStatus();
  }
}

export const signIn = new SignIn();
