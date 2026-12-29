// The sign-in panel with a stand-in backend: what each button asks for and what the user reads.
// @vitest-environment jsdom
import { mount, tick, unmount } from "svelte";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import AccountSignIn from "../AccountSignIn.svelte";
import { api, type SignInEnded } from "../api.svelte";
import { app } from "../state.svelte";
import { signIn } from "./session.svelte";

let view: ReturnType<typeof mount>;
let end: (e: SignInEnded) => void;
const text = () => document.body.textContent!.replace(/\s+/g, " ");
const button = (label: string) => [...document.querySelectorAll("button")].find((b) => b.textContent!.trim().endsWith(label));
async function click(label: string) {
  const b = button(label);
  expect(b, label).toBeTruthy();
  b!.click();
  await settle();
}
const settle = async () => { for (let i = 0; i < 6; i++) { await Promise.resolve(); await tick(); } };
const fresh = (over = {}): SignInEnded => ({ state: "checked", check: { result: "fresh", email: "me@example.com", previous_email: null, environment: [], ...over } });
const work = { id: "w", kind: "claude" as const, name: "Work", folder: "/h/.claude-work" };

beforeEach(() => {
  app.accounts = [{ id: "c", kind: "claude", name: "Claude", folder: null }, work];
  vi.spyOn(app, "refreshAccounts").mockResolvedValue();
  vi.spyOn(app, "refreshStatus").mockResolvedValue();
  vi.spyOn(api, "signinStart").mockResolvedValue({ state: "waiting" });
  vi.spyOn(api, "signinWait").mockImplementation(() => new Promise((r) => (end = r)));
  vi.spyOn(api, "signinCancel").mockResolvedValue({ gone: true, left: null });
  vi.spyOn(api, "signinTerminal").mockResolvedValue("env A=/b claude auth login");
  vi.spyOn(api, "signinCheck").mockResolvedValue({ result: "not_signed_in" });
  vi.spyOn(api, "signinSave").mockResolvedValue({ state: "saved", account_id: "n" });
  view = mount(AccountSignIn, { target: document.body });
});
afterEach(async () => {
  await unmount(view);
  await settle();
  vi.restoreAllMocks();
});

it("adds a new account after the browser and the user's own yes", async () => {
  await click("Continue with Claude");
  expect(api.signinStart).toHaveBeenCalledExactlyOnceWith(expect.any(String), "claude", null);
  expect(text()).toContain("Continue in your browser");
  end(fresh());
  await settle();
  expect(text()).toContain("Signed in as me@example.com");
  expect(document.querySelector("input")!.value).toBe("Claude 2");
  expect(api.signinSave).not.toHaveBeenCalled();
  await click("Add account");
  expect(api.signinSave).toHaveBeenCalledExactlyOnceWith(expect.any(String), "Claude 2");
  expect(text()).toContain("Account added");
  expect(app.refreshAccounts).toHaveBeenCalled();
});

it("keeps the typed name when it is taken", async () => {
  vi.mocked(api.signinSave).mockResolvedValue({ state: "failed", reason: "name_taken" });
  await click("Continue with ChatGPT");
  end(fresh({ email: null }));
  await settle();
  const field = document.querySelector("input")!;
  field.value = "Work";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  await click("Add account");
  expect(text()).toContain("Another account has that name");
  expect(document.querySelector("input")!.value).toBe("Work");
});

it("asks before replacing a sign-in, and says when the account changed", async () => {
  signIn.reconnect(work);
  await settle();
  expect(text()).toContain("Sign in to Work again?");
  expect(api.signinStart).not.toHaveBeenCalled();
  await click("Keep the current one");
  expect(button("Continue with Claude")).toBeTruthy();
  signIn.reconnect(work);
  await settle();
  await click("Sign in again");
  expect(api.signinStart).toHaveBeenCalledExactlyOnceWith(expect.any(String), "claude", "w");
  end(fresh({ previous_email: "old@example.com", environment: ["ANTHROPIC_API_KEY"] }));
  await settle();
  expect(text()).toContain("Work was signed in as old@example.com before. It now uses me@example.com.");
  expect(text()).toContain("ANTHROPIC_API_KEY");
});

it("cancels, and can try again", async () => {
  await click("Continue with Claude");
  await click("Cancel sign-in");
  expect(api.signinCancel).toHaveBeenCalledTimes(1);
  expect(text()).toContain("Sign-in cancelled");
  await click("Try again");
  expect(api.signinStart).toHaveBeenCalledTimes(2);
  expect(vi.mocked(api.signinStart).mock.calls[0][0]).not.toBe(vi.mocked(api.signinStart).mock.calls[1][0]);
});

it("asks again before Try again replaces an account's sign-in", async () => {
  signIn.reconnect(work);
  await settle();
  await click("Sign in again");
  await click("Cancel sign-in");
  expect(text()).toContain("Sign-in cancelled");
  await click("Try again");
  expect(text()).toContain("Sign in to Work again?");
  expect(api.signinStart).toHaveBeenCalledTimes(1);
  await click("Keep the current one");
  expect(api.signinStart).toHaveBeenCalledTimes(1);
  expect(button("Continue with Claude")).toBeTruthy();
});

it("doesn't ask again by itself when stopping can't be confirmed", async () => {
  vi.mocked(api.signinCancel).mockResolvedValueOnce({ gone: false, left: null });
  await click("Continue with Claude");
  await click("Cancel sign-in");
  expect(text()).toContain("couldn’t be closed");
  expect(api.signinCancel).toHaveBeenCalledTimes(1);
  await click("Try again");
  expect(text()).toContain("Sign-in cancelled");
});

it("falls back to a terminal command and waits there for a new sign-in", async () => {
  await click("Continue with Claude");
  await click("The page couldn’t connect back");
  expect(api.signinTerminal).toHaveBeenCalledExactlyOnceWith(expect.any(String), true);
  end({ state: "stopped" });
  await settle();
  expect(text()).toContain("env A=/b claude auth login");
  await click("I’ve finished");
  expect(text()).toContain("This account isn't signed in.");
  vi.mocked(api.signinCheck).mockResolvedValue((fresh() as { check: { result: "fresh"; email: string } }).check);
  await click("I’ve finished");
  expect(text()).toContain("Signed in as me@example.com");
});

it("stops when the time is up", async () => {
  await click("Continue with Claude");
  end({ state: "timed_out" });
  await settle();
  expect(text()).toContain("Sign-in timed out");
  expect(api.signinCancel).toHaveBeenCalledTimes(1);
});

it.each([["workers_running", "Workers or replies are using this account"], ["port_busy", "port Codex needs"], ["cli_outdated", "Update it"]] as const)("explains %s", async (reason, says) => {
  vi.mocked(api.signinStart).mockResolvedValue({ state: "failed", reason });
  await click("Continue with ChatGPT");
  expect(text()).toContain(says);
  expect(api.signinWait).not.toHaveBeenCalled();
});

it("stops the sign-in when the user leaves", async () => {
  await click("Continue with Claude");
  await unmount(view);
  await settle();
  expect(api.signinCancel).toHaveBeenCalledTimes(1);
  view = mount(AccountSignIn, { target: document.body });
  await settle();
  expect(button("Continue with Claude")!.disabled).toBe(false);
});

it("warns about an account that is already here, and where the sign-in stays", async () => {
  await click("Continue with Claude");
  end(fresh({ same_as: "Work", folder: "/h/.claude-council-1" }));
  await settle();
  expect(text()).toContain("This is the account that Work uses");
  expect(text()).toContain("the sign-in stays in /h/.claude-council-1");
  expect(button("Add account")).toBeUndefined();
  await click("Add anyway");
  expect(api.signinSave).toHaveBeenCalledTimes(1);
});

it("says what to look out for when Codex can't tell", async () => {
  app.accounts = [...app.accounts, { id: "x", kind: "codex", name: "Team", folder: null }];
  await click("Continue with ChatGPT");
  end(fresh({ email: null }));
  await settle();
  expect(text()).toContain("it may be the same as Team");
});

it.each([
  [{ state: "changed", email: "b@example.com", previous_email: "a@example.com" }, "Work is now signed in as b@example.com, not a@example.com"],
  [{ state: "kept" }, "Work is still signed in to the same account"],
  [{ state: "signed_out" }, "Work is signed out now"],
  [null, "it may need signing in again"],
] as const)("says after Cancel what the account holds: %j", async (left, says) => {
  vi.mocked(api.signinCancel).mockResolvedValue({ gone: true, left });
  signIn.reconnect(work);
  await settle();
  await click("Sign in again");
  // The program's own end can be reported first, and says less.
  let cancelled: (v: { gone: boolean; left: typeof left }) => void = () => {};
  vi.mocked(api.signinCancel).mockImplementation(() => new Promise((r) => (cancelled = r)));
  await click("Cancel sign-in");
  end({ state: "stopped" });
  await settle();
  cancelled({ gone: true, left });
  await settle();
  expect(text()).toContain(says);
});

it("offers a test prompt when Codex can't confirm a sign-in from the terminal", async () => {
  const team = { id: "x", kind: "codex" as const, name: "Team", folder: null };
  app.accounts = [...app.accounts, team];
  vi.mocked(api.signinStart).mockResolvedValue({ state: "terminal", command: "codex login" });
  vi.mocked(api.signinCheck).mockResolvedValue({ result: "unchanged" });
  const test = vi.spyOn(app, "runTest").mockResolvedValue();
  signIn.reconnect(team);
  await settle();
  await click("Sign in again");
  expect(button("Close and send a test prompt")).toBeUndefined();
  await click("I’ve finished");
  expect(text()).toContain("Codex can’t show");
  await click("Close and send a test prompt");
  expect(api.signinCancel).toHaveBeenCalledTimes(1);
  expect(test).toHaveBeenCalledExactlyOnceWith("x");
  expect(button("Continue with Claude")).toBeTruthy();
});
