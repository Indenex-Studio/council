// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import Settings from "../views/Settings.svelte";
import { app } from "./state.svelte";

vi.hoisted(() => { Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }); });
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));

const ipc = vi.mocked(invoke);
const target = document.createElement("main");
let settings: ReturnType<typeof mount>;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); };
const button = (name: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === name)!;
const field = (name: string) => target.querySelector<HTMLSelectElement>('[aria-label="Coverage ' + name + '"]')!;
function choose(name: string, value: string) {
  field(name).value = value;
  field(name).dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
}
function expiry(value: string) {
  const input = target.querySelector<HTMLInputElement>('[aria-label="Coverage expiry"]')!;
  input.value = value;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
}
const row = { id: "fixture", provider: "codex", account_id: "first", efforts: ["medium"], speeds: ["standard"],
  source: "codex:model/list", can_confirm: true, transport: "cloud", billing_source: "unknown", available: false };
const data = { models: [row, { ...row, id: "paid", requires_credits: true }, { ...row, id: "fable-disabled" },
  { ...row, id: "other", account_id: "second" }, { ...row, id: "local", transport: "local" },
  { ...row, id: "unverified", can_confirm: false }], agents: [], usage: [], policy: {} };
async function open() {
  ipc.mockReset().mockResolvedValue(data);
  app.accounts = ["first", "second"].map(id => ({ id, name: id, kind: "codex", folder: null }));
  localStorage.setItem("council.settingsTab", "routing");
  document.body.append(target);
  settings = mount(Settings, { target });
  await settle();
  target.querySelector("details")!.open = true;
}
afterEach(async () => {
  await unmount(settings);
  target.remove();
  localStorage.removeItem("council.settingsTab");
  app.accounts = [];
});

it("requires an explicit expiring confirmation and revokes only that exact destination", async () => {
  await open();
  choose("account", "first");
  choose("transport", "cloud");
  await settle();
  expect([...field("model").options].map(o => o.value)).toEqual(["", "fixture"]);
  choose("model", "fixture");
  expect(target.textContent).toContain("Coverage source · unknown");
  expect(target.textContent).toContain("codex:model/list");
  const boxes = target.querySelectorAll<HTMLInputElement>('details input[type="checkbox"]');
  expect([...boxes].every(b => !b.checked)).toBe(true);
  expiry("2099-06-01T12:00");
  expect(button("Confirm coverage").disabled).toBe(true);
  boxes[0].click();
  expiry("2000-01-01T00:00");
  expect(button("Confirm coverage").disabled).toBe(true);
  expect(ipc.mock.calls.every(([cmd]) => cmd === "orchestration_get")).toBe(true);
  expiry("2099-06-01T12:00");
  const expires_at_ms = Date.parse("2099-06-01T12:00");
  const scope = { provider: "codex", account_id: "first", model: "fixture", transport: "cloud" };
  ipc.mockResolvedValue({ ...data, models: [{ ...row, available: true, billing_source: "owner", expires_at_ms }] });
  button("Confirm coverage").click();
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_subscription", { input: { ...scope, action: "confirm",
    subscription_only: true, current_generation: false, expires_at_ms } });
  choose("model", "fixture");
  expect(target.textContent).toContain("Coverage source · owner");
  expect(target.textContent).toContain("Explicit selections only");
  ipc.mockResolvedValue(data);
  button("Revoke coverage").click();
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_subscription", { input: { ...scope, action: "revoke" } });
  choose("model", "fixture");
  expect(button("Confirm coverage").disabled).toBe(true);
  expect(ipc.mock.calls.filter(([cmd]) => cmd !== "orchestration_get").map(([cmd]) => cmd))
    .toEqual(["orchestration_subscription","orchestration_subscription"]);
});

it("discards stale catalog replies and clears attestations on scope changes", async () => {
  await open();
  let resolve!: (value: unknown) => void;
  ipc.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  choose("account", "first");
  choose("transport", "cloud");
  await settle();
  resolve({ ...data, models: [] });
  await settle();
  choose("model", "fixture");
  expiry("2099-06-01T12:00");
  target.querySelector<HTMLInputElement>('details input[type="checkbox"]')!.click();
  await settle();
  expect(button("Confirm coverage").disabled).toBe(false);
  choose("account", "second");
  await settle();
  expect(field("model").value).toBe("");
  choose("model", "other");
  expect(button("Confirm coverage").disabled).toBe(true);
  expect(field("expiry").value).toBe("");
  expect(ipc.mock.calls.every(([cmd]) => cmd === "orchestration_get")).toBe(true);
});

it("withdraws expired coverage and invalidates pending previews without discarding a draft", async () => {
  await open();
  choose("account", "first");
  choose("transport", "cloud");
  await settle();
  const profile = [...target.querySelectorAll("select")].find(s => s.closest("label")?.textContent.trim().startsWith("Profile"))!;
  profile.value = "quality";
  profile.dispatchEvent(new Event("change", { bubbles: true }));
  flushSync();
  ipc.mockResolvedValueOnce({ ...data, models: [{ ...row, available: true, billing_source: "owner",
    expires_at_ms: Date.now() + 350 }] });
  button("Reload evidence").click();
  await settle();
  choose("model", "fixture");
  expect(button("Revoke coverage")).toBeDefined();
  let resolve!: (value: unknown) => void;
  ipc.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  button("Preview route").click();
  await vi.waitFor(() => expect(field("model").value).toBe(""));
  resolve({ status: "blocked", reason: "stale coverage preview" });
  await settle();
  choose("model", "fixture");
  expect(target.textContent).toContain("Coverage source · unknown");
  expect(target.textContent).not.toContain("stale coverage preview");
  expect(profile.value).toBe("quality");
});

it("limits Claude to observed local IDs and requires explicit sourced effort and task evidence", async () => {
  await open();
  app.accounts[1].kind = "claude";
  ipc.mockResolvedValue({ ...data, models: [{ ...row, source: "claude:init", account_id: "second", provider: "claude", transport: "local", efforts: [] }] });
  choose("account", "second");
  await settle();
  expect(field("transport").options[1].disabled).toBe(true);
  choose("model", "fixture");
  expiry("2099-06-01T12:00");
  target.querySelector<HTMLInputElement>('details input[type="checkbox"]')!.click();
  await settle();
  expect(button("Confirm coverage").disabled).toBe(true);
  for (const value of ["medium", "review"]) target.querySelector<HTMLInputElement>('details input[value="' + value + '"]')!.click();
  await settle();
  expect(button("Confirm coverage").disabled).toBe(true);
  const ref = target.querySelector<HTMLInputElement>('[aria-label="Evidence reference"]')!;
  ref.value = "offline report";
  ref.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  button("Confirm coverage").click();
  await settle();
  expect(ipc).toHaveBeenCalledWith("orchestration_subscription", { input: expect.objectContaining({
    account_id: "second", provider: "claude", transport: "local", capabilities: ["review"],
    efforts: ["medium"], evidence_ref: "offline report", current_generation: false,
  }) });
});
