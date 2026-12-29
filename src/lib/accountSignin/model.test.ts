import { describe, expect, it } from "vitest";
import {
  canStart, createSignIn, reduceSignIn, stopNeeded,
  type ProfileCheck, type SignInBackendEvent, type SignInContext, type SignInEvent, type SignInState,
} from "./model";

const settings: SignInContext = { view: "settings", projectId: null };
const elsewhere: SignInContext = { view: "project", projectId: "p1" };
const A1 = "s:1";
const A2 = "s:2";

function freeze<T>(v: T): T {
  if (v && typeof v === "object") Object.values(Object.freeze(v)).forEach(freeze);
  return v;
}
/** Runs events over frozen states, so any mutation throws. */
const run = (s: SignInState, ...events: SignInEvent[]) =>
  events.reduce((state, e) => freeze(reduceSignIn(state, freeze(e))), freeze(s));

const fresh = createSignIn("s", settings);
const choose: SignInEvent = { type: "provider_chosen", kind: "claude" };
const start: SignInEvent = { type: "start_requested" };
const cancel = (attemptId = A1): SignInEvent => ({ type: "cancel_requested", attemptId });
const retry = (attemptId = A1): SignInEvent => ({ type: "retry_requested", attemptId });
const save = (name = "Work", attemptId = A1): SignInEvent => ({ type: "save_requested", attemptId, name });
const dismiss = (attemptId = A1): SignInEvent => ({ type: "dismissed", attemptId });
const browser = (attemptId = A1): SignInEvent => ({ type: "browser_waiting", attemptId });
const limit = (attemptId = A1): SignInEvent => ({ type: "time_limit_reached", attemptId });
const stopped = (attemptId = A1): SignInEvent => ({ type: "stopped", attemptId });
const stuck = (attemptId = A1): SignInEvent => ({ type: "stop_unconfirmed", attemptId });
const check = (c: ProfileCheck, attemptId = A1): SignInEvent => ({ type: "profile_checked", attemptId, check: c });
const verified = (attemptId = A1) => check({ result: "fresh", email: "me@example.com" }, attemptId);
const saved = (n = 1, attemptId = A1): SignInEvent => ({ type: "saved", attemptId, save: n, accountId: "acc" });
const saveFailed = (n = 1, attemptId = A1): SignInEvent => ({ type: "save_failed", attemptId, save: n, reason: "could_not_save" });
const terminal = (attemptId = A1): SignInEvent => ({ type: "terminal_requested", attemptId });
const ready = (attemptId = A1): SignInEvent => ({ type: "terminal_ready", attemptId, command: "env X=1 claude auth login" });
const finished = (attemptId = A1): SignInEvent => ({ type: "terminal_check_requested", attemptId });
const move = (context = elsewhere): SignInEvent => ({ type: "context_changed", context });

const starting = run(fresh, choose, start);
const waiting = run(starting, browser());
const checking = run(waiting, stopped());
const stopping = run(waiting, cancel());
const review = run(checking, verified());
const saving = run(review, save());
const done = run(saving, saved());
const unconfirmed = run(checking, check({ result: "unchanged" }));

describe("choosing and starting", () => {
  it("starts only when asked, after a provider was chosen", () => {
    expect(run(fresh, start)).toBe(fresh);
    const chosen = run(fresh, choose, { type: "provider_chosen", kind: "codex" });
    expect(chosen).toMatchObject({ phase: "choosing", target: { mode: "new", kind: "codex" }, attempts: 0 });
    expect(canStart(fresh)).toBe(false);
    expect(canStart(chosen)).toBe(true);
    expect(run(chosen, start)).toMatchObject({ phase: "starting", attempt: { id: A1, target: { kind: "codex" } } });
  });

  it("ignores a second start and a provider change while an attempt is under way", () => {
    for (const s of [starting, waiting, checking, stopping, review, saving]) {
      expect(run(s, start)).toBe(s);
      expect(run(s, choose)).toBe(s);
    }
  });

  it("reports a CLI that could not start", () => {
    const failed = run(starting, { type: "start_failed", attemptId: A1, reason: "cli_missing" });
    expect(failed).toMatchObject({ phase: "ended", outcome: { kind: "failed", reason: "cli_missing" } });
    expect(stopNeeded(failed)).toBeNull();
  });
});

describe("the way to a saved account", () => {
  it("goes through the browser, the check, the review and the save", () => {
    expect(waiting.phase).toBe("waiting_for_browser");
    expect(checking.phase).toBe("checking");
    expect(review).toMatchObject({ phase: "review", account: { email: "me@example.com" }, saveError: null });
    expect(saving).toMatchObject({ phase: "saving", name: "Work", saves: 1 });
    expect(done).toMatchObject({ phase: "saved", accountId: "acc" });
  });

  it("never takes the CLI ending as success", () => {
    expect(run(checking, stopped(), stopped())).toBe(checking);
    expect(run(checking, saved())).toBe(checking);
    expect(run(review, saved())).toBe(review); // not saved before the user asks
  });

  it("accepts a check that arrives without a separate stopped event", () => {
    expect(run(starting, verified()).phase).toBe("review");
    expect(run(waiting, verified())).toEqual(review);
  });

  it.each(["unchanged", "not_finished", "not_subscription", "not_signed_in", "could_not_check"] as const)("treats %s as unconfirmed", (result) => {
    expect(run(checking, check({ result }))).toMatchObject({ phase: "ended", outcome: { kind: "unconfirmed", reason: result } });
  });

  it("needs a name for a new account", () => {
    expect(run(review, save("  "))).toBe(review);
    expect(run(review, save(" Home "))).toMatchObject({ phase: "saving", name: "Home" });
  });

  it("can close the review without saving", () => {
    expect(run(review, dismiss())).toMatchObject({ phase: "choosing", target: null, leftover: null });
  });
});

describe("finishing in a terminal", () => {
  const switching = run(waiting, terminal());
  const open = run(switching, ready());

  it("shows the command only once Council's own CLI is gone", () => {
    expect(switching).toMatchObject({ phase: "terminal", command: null });
    expect(run(switching, stopped(), finished())).toBe(switching);
    expect(open).toMatchObject({ phase: "terminal", command: "env X=1 claude auth login", checking: false });
    expect(run(starting, ready())).toEqual(open); // no browser can be opened at all
    expect(run(switching, stuck())).toMatchObject({ phase: "stopping", stopUnconfirmed: true });
  });

  it("ends only with a new sign-in that the user asked to check", () => {
    expect(run(open, verified(), stopped(), limit())).toBe(open);
    const asked = run(open, finished());
    expect(asked).toMatchObject({ checking: true });
    expect(run(asked, finished())).toBe(asked);
    const not = run(asked, check({ result: "unchanged" }));
    expect(not).toMatchObject({ phase: "terminal", checking: false, note: "unchanged", command: "env X=1 claude auth login" });
    expect(run(not, finished(), verified())).toEqual(review);
  });

  it("keeps a sign-in that went through as the user switched", () => {
    expect(run(switching, verified())).toEqual(review);
  });

  it("can be cancelled, and is stopped when left", () => {
    expect(run(open, cancel(), stopped())).toMatchObject({ phase: "ended", outcome: { kind: "cancelled" } });
    expect(stopNeeded(run(open, move()))).toBe(A1);
  });
});

describe("a failed save", () => {
  const failed = run(saving, saveFailed());
  it("returns to the review with the account and name kept, and doesn't save again by itself", () => {
    expect(failed).toMatchObject({ phase: "review", name: "Work", account: { email: "me@example.com" }, saveError: "could_not_save", saves: 1 });
  });

  it("lets the user save again, and ignores repeats of the first answer", () => {
    const again = run(failed, save("Work 2"));
    expect(again).toMatchObject({ phase: "saving", saves: 2, name: "Work 2" });
    expect(run(again, saveFailed(1), saved(1))).toBe(again);
    expect(run(again, saved(2)).phase).toBe("saved");
  });

  it("asks for one save however often the button is pressed", () => {
    expect(run(saving, save(), save("Other"))).toBe(saving);
  });
});

describe("cancelling and running out of time", () => {
  it("stays pending until the CLI is confirmed stopped", () => {
    expect(stopping).toMatchObject({ phase: "stopping", because: "cancelled" });
    expect(stopNeeded(stopping)).toBe(A1);
    expect(run(stopping, cancel(), browser(), limit(), retry(), dismiss(), start)).toBe(stopping);
    const ended = run(stopping, stopped());
    expect(ended).toMatchObject({ phase: "ended", outcome: { kind: "cancelled" } });
    expect(stopNeeded(ended)).toBeNull();
  });

  it("says when stopping could not be confirmed, and lets the user ask again", () => {
    const unsure = run(stopping, stuck());
    expect(unsure).toMatchObject({ phase: "stopping", stopUnconfirmed: true });
    expect(stopNeeded(unsure)).toBe(A1);
    expect(run(unsure, retry(), dismiss())).toBe(unsure);
    expect(run(unsure, cancel())).toEqual(stopping);
  });

  it("keeps timed out apart from unconfirmed", () => {
    const late = run(waiting, limit());
    expect(late).toMatchObject({ phase: "stopping", because: "timed_out" });
    expect(run(late, stuck(), cancel(), stopped())).toMatchObject({ phase: "ended", outcome: { kind: "timed_out" } });
    expect(unconfirmed).toMatchObject({ phase: "ended", outcome: { kind: "unconfirmed" } });
    expect(run(checking, limit())).toBe(checking); // it had already ended by itself
  });

  it("stays cancelled when the sign-in went through at the same moment", () => {
    const ended = run(stopping, verified());
    expect(ended).toMatchObject({ phase: "ended", outcome: { kind: "cancelled" } });
    expect(run(ended, verified(), stopped())).toBe(ended);
  });

  it("ends when the CLI never started", () => {
    expect(run(starting, cancel(), { type: "start_failed", attemptId: A1, reason: "could_not_start" }))
      .toMatchObject({ phase: "ended", outcome: { kind: "cancelled" } });
  });

  it("has nothing to stop once the CLI has ended", () => {
    const ended = run(checking, cancel());
    expect(ended).toMatchObject({ phase: "ended", outcome: { kind: "cancelled" } });
    expect(run(ended, verified())).toBe(ended);
  });
});

describe("retry, reconnect and late answers", () => {
  it("retries only when asked, as a new attempt that old events can't touch", () => {
    const second = run(unconfirmed, retry());
    expect(second).toMatchObject({ phase: "starting", attempt: { id: A2, target: { mode: "new", kind: "claude" } } });
    expect(run(second, retry(), browser(), limit(), stopped(), stuck(), verified(), saved(), cancel())).toBe(second);
    expect(run(second, browser(A2)).phase).toBe("waiting_for_browser");
  });

  it("doesn't match events from another session", () => {
    expect(run(starting, browser("before-reload:1"))).toBe(starting);
  });

  it("reconnects an existing account under its own name", () => {
    const again = run(fresh, { type: "reconnect_chosen", account: { id: "c2", kind: "codex", name: "Second" } }, start);
    const target = { mode: "reconnect", kind: "codex", accountId: "c2", name: "Second" };
    expect(again).toMatchObject({ phase: "starting", attempt: { target } });
    expect(run(again, stopped(), check({ result: "unchanged" }))).toMatchObject({ phase: "ended", attempt: { target }, outcome: { kind: "unconfirmed" } });
    expect(run(again, verified(), save("Ignored"))).toMatchObject({ phase: "saving", name: "Second", attempt: { target } });
  });

  it("asks again before a retry replaces an existing account's sign-in", () => {
    const again = run(fresh, { type: "reconnect_chosen", account: { id: "c2", kind: "codex", name: "Second" } }, start);
    for (const result of [run(again, cancel(), stopped()), run(again, check({ result: "unchanged" })), run(again, { type: "start_failed", attemptId: A1, reason: "port_busy" })]) {
      const asked = run(result, retry());
      expect(asked).toMatchObject({ phase: "choosing", target: { mode: "reconnect", accountId: "c2" }, attempts: 1 });
      expect(run(asked, start)).toMatchObject({ phase: "starting", attempt: { id: A2, target: { accountId: "c2" } } });
    }
  });

  it("can choose another provider after a result, without starting it", () => {
    for (const s of [unconfirmed, done])
      expect(run(s, { type: "provider_chosen", kind: "codex" })).toMatchObject({ phase: "choosing", target: { kind: "codex" }, attempts: 1 });
  });

  it("ignores repeated final events", () => {
    expect(run(review, verified(), stopped())).toBe(review);
    expect(run(done, saved(), saveFailed(), verified(), stopped())).toBe(done);
    expect(run(unconfirmed, verified(), check({ result: "unchanged" }))).toBe(unconfirmed);
  });
});

describe("moving to another project or view", () => {
  it("does nothing when the place is the same", () => {
    expect(run(waiting, move({ ...settings }))).toBe(waiting);
  });

  it("starts clean, but not before the attempt left behind has stopped", () => {
    for (const s of [starting, waiting, stopping]) {
      const left = run(s, move(), choose);
      expect(left).toMatchObject({ phase: "choosing", context: elsewhere, leftover: { attemptId: A1, waitingFor: "stop" } });
      expect(left).not.toHaveProperty("attempt");
      expect(stopNeeded(left)).toBe(A1);
      expect(run(left, start, browser(), limit(), stopped("s:9"))).toBe(left);
      const unsure = run(left, stuck());
      expect(canStart(unsure)).toBe(false);
      expect(run(unsure, cancel())).toEqual(left);
      expect(run(unsure, move(settings))).toMatchObject({ leftover: { attemptId: A1, stopUnconfirmed: true } });
      const settled = run(left, verified());
      expect(settled).toMatchObject({ phase: "choosing", leftover: null });
      expect(run(settled, start)).toMatchObject({ phase: "starting", attempt: { id: A2 } });
    }
  });

  it("remembers that stopping was already in doubt", () => {
    expect(run(stopping, stuck(), move())).toMatchObject({ leftover: { attemptId: A1, waitingFor: "stop", stopUnconfirmed: true } });
  });

  it("waits for a save that was under way", () => {
    const left = run(saving, move(), choose);
    expect(stopNeeded(left)).toBeNull();
    expect(run(left, start, stopped(), saved(2))).toBe(left);
    for (const answer of [saved(), saveFailed()]) expect(canStart(run(left, answer))).toBe(true);
  });

  it("leaves nothing behind when nothing was running", () => {
    for (const s of [fresh, checking, review, unconfirmed, done]) {
      const left = run(s, move());
      expect(left).toMatchObject({ phase: "choosing", target: null, leftover: null });
      expect(run(left, verified(), saved())).toBe(left);
    }
  });
});

it("offers no action in Council Remote", () => {
  const remote = createSignIn("s", settings, true);
  expect(run(remote, choose, { type: "reconnect_chosen", account: { id: "a", kind: "claude", name: "A" } }, start)).toBe(remote);
  expect(canStart(run(remote, move()))).toBe(false);
});

it("keeps nothing but the modelled fields, whatever a backend event carries", () => {
  const secret = "https://login.example/?code=SECRET";
  const extra = { url: secret, token: secret, log: secret, exit_code: 0 };
  const raw = (e: object) => ({ ...e, ...extra }) as unknown as SignInBackendEvent;
  const states = [
    run(starting, raw(browser())),
    run(starting, raw({ type: "start_failed", attemptId: A1, reason: secret })),
    run(checking, raw({ type: "profile_checked", attemptId: A1, check: { result: secret, ...extra } })),
    run(checking, raw({ type: "profile_checked", attemptId: A1, check: { result: "fresh", email: secret, ...extra } })),
    run(checking, raw({ type: "profile_checked", attemptId: A1, check: { result: "fresh", email: "me@example.com?code=SECRET" } })),
    run(saving, raw({ type: "save_failed", attemptId: A1, save: 1, reason: secret })),
    run(saving, raw(saved())),
    run(waiting, raw({ type: "output", attemptId: A1 })),
  ];
  const odd = run(checking, raw({ type: "profile_checked", attemptId: A1, check: { result: "fresh", email: "me\u202e@example.com", previous_email: secret, environment: [secret, "ANTHROPIC_API_KEY"] } }));
  expect(odd).toMatchObject({ account: { email: null, previousEmail: null, environment: ["ANTHROPIC_API_KEY"] } });
  for (const s of states) expect(JSON.stringify(s)).not.toMatch(/SECRET|exit_code/);
  expect(states[2]).toMatchObject({ phase: "ended", outcome: { kind: "unconfirmed", reason: "could_not_check" } });
});

it("holds its rules over long random event sequences", () => {
  let seed = 7;
  const pick = <T>(list: T[]): T => list[(seed = (seed * 48271) % 2147483647) % list.length];
  const reached = new Set<string>();
  for (let round = 0; round < 400; round++) {
    let s = fresh;
    let live: string | null = null; // the CLI that may still be running
    for (let step = 0; step < 40; step++) {
      const id = `s:${Math.max(1, s.attempts - pick([0, 0, 0, 1]))}`;
      const n = pick([1, 1, 2]);
      const e = pick([
        choose, start, start, cancel(id), retry(id), save("Work", id), dismiss(id), move(pick([settings, elsewhere])),
        browser(id), limit(id), stopped(id), stuck(id), verified(id), check({ result: "unchanged" }, id), saved(n, id), saveFailed(n, id),
        terminal(id), ready(id), finished(id),
      ]);
      const next = run(s, e);
      if (next.attempts !== s.attempts) {
        expect(["start_requested", "retry_requested"]).toContain(e.type);
        expect(live).toBeNull();
        live = `s:${next.attempts}`;
      } else if ("attemptId" in e && e.attemptId === live && ["stopped", "profile_checked"].includes(e.type) && next.phase !== "terminal") live = null;
      if (next.phase === "review" && s.phase !== "review") expect(["profile_checked", "save_failed"]).toContain(e.type);
      if (next.phase === "saving" && s.phase !== "saving") expect([s.phase, e.type]).toEqual(["review", "save_requested"]);
      if (next.phase === "saved" && s.phase !== "saved") expect([s.phase, e.type]).toEqual(["saving", "saved"]);
      if (["choosing", "ended"].includes(next.phase)) expect(stopNeeded(next)).toBe(live);
      reached.add(next.phase);
      s = next;
    }
  }
  expect(reached.size).toBe(10);
});
