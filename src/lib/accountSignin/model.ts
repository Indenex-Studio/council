// What the desktop sign-in screen shows while the user signs in to a Claude or
// Codex account. Pure: it starts nothing, reads nothing and decides no access.
// The backend runs the CLI, checks the profile and saves; this only follows it.
//
// Wiring: dispatch the user's action, then act on the change in state. Call the
// backend's start when `phase` becomes "starting" and its save when it becomes
// "saving", with the attempt ID (and save number) from the state. After every
// change, ask the backend to stop the attempt `stopNeeded` names, if any, unless
// the change was the backend saying that it couldn't: then the user asks again.
import type { Account, BackendKind } from "../api.svelte";

/** Where the screen is open. Moving to another project or view leaves the attempt behind. */
export interface SignInContext {
  view: string;
  projectId: string | null;
}

/** "new" signs in to a fresh profile. "reconnect" signs in again to an account Council already has. */
export type SignInTarget =
  | { mode: "new"; kind: BackendKind }
  | { mode: "reconnect"; kind: BackendKind; accountId: string; name: string };

export interface Attempt {
  /** Unique within one `createSignIn` session. Every backend event names it. */
  id: string;
  target: SignInTarget;
}

/** Who the verified profile belongs to, for the user to review. Null when the CLI doesn't say. */
export interface VerifiedAccount {
  email: string | null;
  /** Who this profile was signed in as before. Null when unknown or nobody. */
  previousEmail: string | null;
  /** Names of variables Council was started with that its workers may use instead of this sign-in. */
  environment: string[];
  /** The name of another account in Council with the same email. Codex doesn't tell. */
  sameAs: string | null;
  /** A new account's folder. The sign-in stays there even if the user doesn't add it. */
  folder: string | null;
}

/** What a cancelled or timed-out sign-in left in its profile. The browser may have finished just before. */
export type Left =
  | { state: "changed"; email: string; previous_email: string }
  | { state: "kept" }
  | { state: "signed_out" }
  | { state: "stored"; folder: string };

const UNCONFIRMED = ["unchanged", "not_finished", "not_subscription", "not_signed_in", "could_not_check"] as const;
const START_FAILURES = ["cli_missing", "cli_outdated", "port_busy", "workers_running", "shared_profile", "profile_unclear", "busy", "could_not_start"] as const;
const SAVE_FAILURES = ["already_added", "name_taken", "could_not_save"] as const;
export type UnconfirmedReason = (typeof UNCONFIRMED)[number];
export type StartFailure = (typeof START_FAILURES)[number];
export type SaveFailure = (typeof SAVE_FAILURES)[number];
/** `v` if it is one of `list`, else its last entry, so an unknown reason is never shown. */
const known = <T extends string>(list: readonly T[], v: string): T => list.find((x) => x === v) ?? list[list.length - 1];

/** Why an attempt ended without an account to review. */
export type Outcome =
  | { kind: "cancelled"; left?: Left }
  /** The time limit passed and the CLI is confirmed stopped. */
  | { kind: "timed_out"; left?: Left }
  /** The CLI ended by itself, but no new sign-in was verified. */
  | { kind: "unconfirmed"; reason: UnconfirmedReason }
  | { kind: "failed"; reason: StartFailure };

/** An attempt the user walked away from. Nothing new starts until the backend settles it. */
export type Leftover =
  | { attemptId: string; waitingFor: "stop"; stopUnconfirmed: boolean }
  | { attemptId: string; waitingFor: "save"; save: number };

type Phase =
  | { phase: "choosing"; target: SignInTarget | null; leftover: Leftover | null }
  | { phase: "starting"; attempt: Attempt }
  | { phase: "waiting_for_browser"; attempt: Attempt }
  /**
   * The user finishes in a terminal window. `command` is null until the CLI Council started is gone.
   * Only a check the user asks for ends this: `note` says why the last one didn't.
   */
  | { phase: "terminal"; attempt: Attempt; command: string | null; checking: boolean; note: UnconfirmedReason | null }
  /** The CLI has ended, which proves nothing yet: the backend is checking the profile. */
  | { phase: "checking"; attempt: Attempt }
  /** Cancelled or out of time, but the CLI may still be running. */
  | { phase: "stopping"; attempt: Attempt; because: "cancelled" | "timed_out"; stopUnconfirmed: boolean }
  | { phase: "ended"; attempt: Attempt; outcome: Outcome }
  /** Verified, not saved. `saves` counts the save requests so far. */
  | { phase: "review"; attempt: Attempt; account: VerifiedAccount; name: string; saves: number; saveError: SaveFailure | null }
  | { phase: "saving"; attempt: Attempt; account: VerifiedAccount; name: string; saves: number }
  | { phase: "saved"; attempt: Attempt; accountId: string };

export type SignInState = Phase & {
  readonly session: string;
  /** Attempts started so far in this session. */
  readonly attempts: number;
  /** Council Remote only looks: no user action does anything there. */
  readonly remote: boolean;
  readonly context: SignInContext;
};

/** What the user did. Actions on an attempt name it, so a stale button does nothing. */
export type SignInUserEvent =
  | { type: "provider_chosen"; kind: BackendKind }
  | { type: "reconnect_chosen"; account: Pick<Account, "id" | "kind" | "name"> }
  | { type: "start_requested" }
  /** Also asks again when stopping could not be confirmed. */
  | { type: "cancel_requested"; attemptId: string }
  /** No page opened, or it couldn't connect back. */
  | { type: "terminal_requested"; attemptId: string }
  /** The user says the terminal reported success. */
  | { type: "terminal_check_requested"; attemptId: string }
  | { type: "retry_requested"; attemptId: string }
  /** `name` is used for a new account; a reconnected one keeps its own. */
  | { type: "save_requested"; attemptId: string; name: string }
  /** Closes a result, or a review without saving. The profile itself is left alone. */
  | { type: "dismissed"; attemptId: string };

export type SignInContextEvent = { type: "context_changed"; context: SignInContext };

/**
 * What the backend checked after the CLI ended. Only "fresh" is a verified new sign-in, and it is always
 * a subscription: a sign-in billed through an API key is "not_subscription".
 */
export type ProfileCheck =
  | { result: "fresh"; email: string | null; previous_email?: string | null; environment?: string[]; same_as?: string | null; folder?: string | null }
  /** "unchanged": the sign-in from before is still there, so this attempt proved nothing. */
  | { result: UnconfirmedReason };

/**
 * What the backend reports. There is deliberately no field for an exit code, a
 * sign-in address or CLI output, and the reducer copies only the fields below.
 */
export type SignInBackendEvent = { attemptId: string } & (
  | { type: "browser_waiting" }
  /** No CLI of Council's is running. The user runs this command. */
  | { type: "terminal_ready"; command: string }
  /** The CLI never ran, so there is nothing to stop. */
  | { type: "start_failed"; reason: StartFailure }
  /** The backend gave up waiting. The CLI may still be running. */
  | { type: "time_limit_reached" }
  /** The CLI is confirmed gone, for whatever reason. */
  | { type: "stopped"; left?: Left | null }
  | { type: "stop_unconfirmed" }
  /** The CLI is confirmed gone and its profile was checked. */
  | { type: "profile_checked"; check: ProfileCheck }
  | { type: "saved"; save: number; accountId: string }
  | { type: "save_failed"; save: number; reason: SaveFailure }
);

export type SignInEvent = SignInUserEvent | SignInContextEvent | SignInBackendEvent;

/** `session` must differ each time (a random UUID), so events from before a reload never match. */
export function createSignIn(session: string, context: SignInContext, remote = false): SignInState {
  return { phase: "choosing", target: null, leftover: null, session, attempts: 0, remote, context: copyContext(context) };
}

export function canStart(s: SignInState): boolean {
  return !s.remote && s.phase === "choosing" && s.target !== null && s.leftover === null;
}

/** The attempt whose CLI must be stopped and isn't confirmed gone. */
export function stopNeeded(s: SignInState): string | null {
  if (s.phase === "stopping") return s.attempt.id;
  return s.phase === "choosing" && s.leftover?.waitingFor === "stop" ? s.leftover.attemptId : null;
}

/** The next state. An event that doesn't apply returns the same object. */
export function reduceSignIn(s: SignInState, e: SignInEvent): SignInState {
  switch (e.type) {
    case "context_changed":
      return leave(s, e.context);
    case "provider_chosen":
    case "reconnect_chosen":
    case "start_requested":
    case "cancel_requested":
    case "terminal_requested":
    case "terminal_check_requested":
    case "retry_requested":
    case "save_requested":
    case "dismissed":
      return s.remote ? s : onUser(s, e);
    default:
      return onBackend(s, e);
  }
}

function onUser(s: SignInState, e: SignInUserEvent): SignInState {
  switch (e.type) {
    case "provider_chosen":
      return choose(s, { mode: "new", kind: e.kind });
    case "reconnect_chosen":
      return choose(s, { mode: "reconnect", kind: e.account.kind, accountId: e.account.id, name: e.account.name });
    case "start_requested":
      return canStart(s) && s.phase === "choosing" && s.target ? begin(s, s.target) : s;
  }
  if (s.phase === "choosing") {
    const l = s.leftover;
    return e.type === "cancel_requested" && l?.waitingFor === "stop" && l.attemptId === e.attemptId && l.stopUnconfirmed
      ? to(s, { phase: "choosing", target: s.target, leftover: { ...l, stopUnconfirmed: false } })
      : s;
  }
  const attempt = s.attempt;
  if (attempt.id !== e.attemptId) return s;
  switch (e.type) {
    case "cancel_requested":
      if (s.phase === "starting" || s.phase === "waiting_for_browser" || s.phase === "terminal")
        return to(s, { phase: "stopping", attempt, because: "cancelled", stopUnconfirmed: false });
      if (s.phase === "stopping" && s.stopUnconfirmed)
        return to(s, { phase: "stopping", attempt, because: s.because, stopUnconfirmed: false });
      // The CLI is already gone, so there is nothing to wait for.
      return s.phase === "checking" ? to(s, { phase: "ended", attempt, outcome: { kind: "cancelled" } }) : s;
    case "terminal_requested":
      return s.phase === "waiting_for_browser" ? to(s, { phase: "terminal", attempt, command: null, checking: false, note: null }) : s;
    case "terminal_check_requested":
      return s.phase === "terminal" && s.command && !s.checking
        ? to(s, { phase: "terminal", attempt, command: s.command, checking: true, note: null })
        : s;
    case "retry_requested":
      if (s.phase !== "ended") return s;
      // Starting again can end the sign-in the account still has, so the user confirms that each time.
      return attempt.target.mode === "reconnect" ? choose(s, attempt.target) : begin(s, attempt.target);
    case "save_requested": {
      const name = attempt.target.mode === "reconnect" ? attempt.target.name : e.name.trim();
      return s.phase === "review" && name
        ? to(s, { phase: "saving", attempt, account: s.account, name, saves: s.saves + 1 })
        : s;
    }
    case "dismissed":
      return s.phase === "ended" || s.phase === "saved" || s.phase === "review"
        ? to(s, { phase: "choosing", target: null, leftover: null })
        : s;
  }
}

function onBackend(s: SignInState, e: SignInBackendEvent): SignInState {
  if (s.phase === "choosing") return settle(s, s.target, s.leftover, e);
  const attempt = s.attempt;
  if (attempt.id !== e.attemptId) return s;
  const running = s.phase === "starting" || s.phase === "waiting_for_browser";
  switch (e.type) {
    case "browser_waiting":
      return s.phase === "starting" ? to(s, { phase: "waiting_for_browser", attempt }) : s;
    case "terminal_ready":
      return s.phase === "starting" || (s.phase === "terminal" && !s.command)
        ? to(s, { phase: "terminal", attempt, command: String(e.command), checking: false, note: null })
        : s;
    case "time_limit_reached":
      return running ? to(s, { phase: "stopping", attempt, because: "timed_out", stopUnconfirmed: false }) : s;
    case "stop_unconfirmed":
      if (s.phase === "terminal" && !s.command) return to(s, { phase: "stopping", attempt, because: "cancelled", stopUnconfirmed: true });
      if (running) return to(s, { phase: "stopping", attempt, because: "timed_out", stopUnconfirmed: true });
      return s.phase === "stopping" && !s.stopUnconfirmed
        ? to(s, { phase: "stopping", attempt, because: s.because, stopUnconfirmed: true })
        : s;
    case "start_failed":
      if (s.phase === "stopping") return to(s, { phase: "ended", attempt, outcome: { kind: s.because } });
      return s.phase === "starting"
        ? to(s, { phase: "ended", attempt, outcome: { kind: "failed", reason: known(START_FAILURES, e.reason) } })
        : s;
    case "stopped":
      if (s.phase === "stopping") {
        const left = plainLeft(e.left);
        return to(s, { phase: "ended", attempt, outcome: left ? { kind: s.because, left } : { kind: s.because } });
      }
      return running ? to(s, { phase: "checking", attempt }) : s;
    case "profile_checked":
      // Cancelled or timed out first: that stands, even if the sign-in went through.
      if (s.phase === "stopping") return to(s, { phase: "ended", attempt, outcome: { kind: s.because } });
      if (s.phase === "terminal") {
        // Without a command yet, the browser step finished just as the user asked for the terminal.
        if (!s.command || (s.checking && e.check.result === "fresh")) return checked(s, attempt, e.check);
        return s.checking ? to(s, { phase: "terminal", attempt, command: s.command, checking: false, note: known(UNCONFIRMED, e.check.result) }) : s;
      }
      return running || s.phase === "checking" ? checked(s, attempt, e.check) : s;
    case "saved":
      return s.phase === "saving" && s.saves === e.save ? to(s, { phase: "saved", attempt, accountId: e.accountId }) : s;
    case "save_failed":
      return s.phase === "saving" && s.saves === e.save
        ? to(s, {
            phase: "review", attempt, account: s.account, name: s.name, saves: s.saves,
            saveError: known(SAVE_FAILURES, e.reason),
          })
        : s;
    default:
      return s;
  }
}

function checked(s: SignInState, attempt: Attempt, check: ProfileCheck): SignInState {
  if (check.result === "fresh") {
    const name = attempt.target.mode === "reconnect" ? attempt.target.name : "";
    const account = {
      email: plainEmail(check.email),
      previousEmail: plainEmail(check.previous_email ?? null),
      environment: (check.environment ?? []).filter((n) => /^[A-Z][A-Z0-9_]{0,63}$/.test(n)),
      sameAs: typeof check.same_as === "string" ? check.same_as.slice(0, 48) : null,
      folder: plainFolder(check.folder),
    };
    return to(s, { phase: "review", attempt, account, name, saves: 0, saveError: null });
  }
  return to(s, { phase: "ended", attempt, outcome: { kind: "unconfirmed", reason: known(UNCONFIRMED, check.result) } });
}

/** Follows an attempt that was left behind, only until it can no longer interfere. */
function settle(s: SignInState, target: SignInTarget | null, l: Leftover | null, e: SignInBackendEvent): SignInState {
  if (!l || l.attemptId !== e.attemptId) return s;
  if (l.waitingFor === "save")
    return (e.type === "saved" || e.type === "save_failed") && e.save === l.save
      ? to(s, { phase: "choosing", target, leftover: null })
      : s;
  if (e.type === "stopped" || e.type === "start_failed" || e.type === "profile_checked")
    return to(s, { phase: "choosing", target, leftover: null });
  return e.type === "stop_unconfirmed" && !l.stopUnconfirmed
    ? to(s, { phase: "choosing", target, leftover: { ...l, stopUnconfirmed: true } })
    : s;
}

function leave(s: SignInState, context: SignInContext): SignInState {
  if (context.view === s.context.view && context.projectId === s.context.projectId) return s;
  return { ...to(s, { phase: "choosing", target: null, leftover: leftBehind(s) }), context: copyContext(context) };
}

function leftBehind(s: SignInState): Leftover | null {
  switch (s.phase) {
    case "choosing":
      return s.leftover;
    case "starting":
    case "waiting_for_browser":
    case "terminal":
      return { attemptId: s.attempt.id, waitingFor: "stop", stopUnconfirmed: false };
    case "stopping":
      return { attemptId: s.attempt.id, waitingFor: "stop", stopUnconfirmed: s.stopUnconfirmed };
    case "saving":
      return { attemptId: s.attempt.id, waitingFor: "save", save: s.saves };
    default:
      return null;
  }
}

/** Choosing only selects. Starting is always its own action. */
function choose(s: SignInState, target: SignInTarget): SignInState {
  if (s.phase === "choosing") return to(s, { phase: "choosing", target, leftover: s.leftover });
  return s.phase === "ended" || s.phase === "saved" ? to(s, { phase: "choosing", target, leftover: null }) : s;
}

function begin(s: SignInState, target: SignInTarget): SignInState {
  const attempts = s.attempts + 1;
  return { ...to(s, { phase: "starting", attempt: { id: `${s.session}:${attempts}`, target } }), attempts };
}

/** Builds the next phase from scratch, so nothing of the previous one lingers. */
function to(s: SignInState, phase: Phase): SignInState {
  return { ...phase, session: s.session, attempts: s.attempts, remote: s.remote, context: s.context };
}

const copyContext = (c: SignInContext): SignInContext => ({ view: c.view, projectId: c.projectId });

const plainFolder = (v: unknown): string | null => (typeof v === "string" && /^\/[^\p{C}?]{1,500}$/u.test(v) ? v : null);

function plainLeft(l: Left | null | undefined): Left | null {
  switch (l?.state) {
    case "changed": {
      const [email, previous_email] = [plainEmail(l.email), plainEmail(l.previous_email)];
      return email && previous_email ? { state: "changed", email, previous_email } : null;
    }
    case "stored": {
      const folder = plainFolder(l.folder);
      return folder ? { state: "stored", folder } : null;
    }
    case "kept":
    case "signed_out":
      return { state: l.state };
    default:
      return null;
  }
}

/** Only something shaped like an email address is ever shown, never an address to open or CLI text. */
function plainEmail(v: string | null): string | null {
  return typeof v === "string" && v.length <= 254 && /^[^\s@:/?#=\p{C}]+@[^\s@:/?#=\p{C}]+$/u.test(v) ? v : null;
}
