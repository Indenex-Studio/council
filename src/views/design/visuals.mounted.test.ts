// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import type { Project } from "../../lib/api.svelte";
import { app } from "../../lib/state.svelte";
import { projects } from "../../lib/projects.svelte";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";
import type { Entry, Snapshot } from "../../lib/design/types";
import Decisions from "./Decisions.svelte";
import Gallery from "./Gallery.svelte";
import Quests from "./Quests.svelte";

vi.hoisted(() => Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }));
vi.mock("@tauri-apps/api/core", async original => ({ ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: async () => () => {} }));

const ipc = vi.mocked(invoke), project = { id: "p", name: "Print" } as Project;
const target = document.createElement("main");
let studio: Studio, mounted: ReturnType<typeof mount> | undefined, saved: Entry[], unreadable: boolean;
const settle = async () => { for (let i = 0; i < 3; i++) { await new Promise(done => setTimeout(done, 0)); flushSync(); arrive(); flushSync(); } };
/** jsdom loads no pictures, so this says what the window would. */
const arrive = () => { for (const i of target.querySelectorAll("img")) if (!arrived.has(i) || arrived.get(i) !== i.src) { arrived.set(i, i.src); i.dispatchEvent(new Event(unreadable ? "error" : "load")); } };
const arrived = new WeakMap<Element, string>();
const text = () => target.textContent!.replace(/\s+/g, " ");
const button = (name: string) => [...target.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent!.trim()) === name)!;
const click = async (name: string) => { expect(button(name), name).toBeTruthy(); button(name).click(); await settle(); };
const radio = (value: string) => { target.querySelector<HTMLInputElement>(`input[type=radio][value="${value}"]`)!.click(); flushSync(); };
const write = (value: string) => { const t = target.querySelector<HTMLTextAreaElement>("form textarea")!; t.value = value; t.dispatchEvent(new Event("input", { bubbles: true })); flushSync(); };
const save = async () => { target.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })); await settle(); };
async function open(view: typeof Gallery, snapshot: Snapshot = sample, subject?: string) {
  studio = new Studio("p");
  studio.snapshot = snapshot;
  studio.state = { ...studio.state, entries: saved };
  if (subject) studio.go({ tab: "visuals", subject });
  mounted = mount(view, { target, props: { studio, project } });
  await settle();
}
const close = async () => { if (mounted) await unmount(mounted); mounted = undefined; };
beforeEach(() => {
  document.body.append(target);
  localStorage.clear();
  saved = [];
  unreadable = false;
  ipc.mockReset().mockImplementation(async (cmd, args) => {
    if (cmd === "design_entry_save") {
      const e = { ...(args as { entry: Entry }).entry, id: "n" + (saved.length + 1), by: "You", created_at: 1000 + saved.length, updated_at: 1000 + saved.length };
      saved = [e, ...saved];
      return e;
    }
    throw Error(cmd);
  });
});
afterEach(async () => { await close(); target.remove(); });

it("approves one exact version of a concept, and asks again when its bytes change", async () => {
  await open(Gallery, sample, "m-fang");
  expect([...target.querySelectorAll("form input[type=radio]")].map(i => (i as HTMLInputElement).value)).not.toContain("in-game");
  expect(text()).toContain("No in-game picture yet");
  radio("approve");
  await save();
  expect(target.querySelector("[role=alert]")!.textContent).toContain("reason");
  expect(saved).toEqual([]);
  write("Reads well from afar.");
  await save();
  const sha = sample.media.find(m => m.id === "m-fang")!.sha256;
  expect(saved).toMatchObject([{ kind: "decision", subject: "m-fang", data: { verdict: "approve", scope: "concept", reason: "Reads well from afar.", media: { id: "m-fang", sha256: sha }, record: "fang" } }]);
  expect(text()).toContain("Concept: approved");

  // A later verdict on the same version replaces the first and keeps it.
  radio("revise");
  write("Too long after all.");
  await save();
  expect(saved[0].data).toMatchObject({ verdict: "revise", supersedes: "n1" });
  expect(text()).toContain("Reads well from afar.");

  studio.snapshot = { ...sample, media: sample.media.map(m => m.id === "m-fang" ? { ...m, sha256: "e".repeat(64) } : m) };
  await settle();
  expect(text()).toContain("This is a new version.");
  expect(text()).toContain("New version, look again");
  expect(text()).not.toContain("Concept: ch");
});

it("sends a decision about a picture to the coordinator, and offers to send the ones that never were", async () => {
  const base = ipc.getMockImplementation()!;
  const sent: Record<string, unknown>[] = [];
  let down = false;
  const onCard = () => [...target.querySelectorAll<HTMLButtonElement>("article button")].find(b => b.textContent === "Send to coordinator");
  ipc.mockImplementation(async (cmd, args, o) => {
    if (cmd === "design_media") return "data:image/png;base64,AA==";
    if (cmd === "chat_image_add") return "copy";
    if (cmd === "project_chat_send") { if (down) throw Error("connection lost"); sent.push(args as never); return; }
    return base(cmd, args, o);
  });
  Object.assign(project, { coordinator_account_id: "lead", reviewer_account_id: null });
  try {
    await open(Gallery, sample, "m-fang");
    radio("revise");
    write("Too long.");
    await save();
    expect(saved).toHaveLength(1);
    expect(sent).toHaveLength(1);
    expect(sent[0]).toMatchObject({ projectId: "p", images: ["copy"] });
    expect(sent[0].text).toMatch(/^My design decision on the picture ".+" in the Design Studio \(.+, version .+\)\. A copy is attached\.\n\nConcept: Changes wanted\.\nWhy: Too long\.$/);
    expect(text()).toContain("Saved. Sent to the coordinator.");
    expect(onCard()).toBeUndefined();

    // Saved but not delivered: it says so, and the card still offers it, also after the page was opened again.
    down = true;
    radio("approve");
    write("Fine after all.");
    await save();
    expect(saved).toHaveLength(2);
    expect(target.querySelector("form [role=alert]")!.textContent).toContain("saved, but it wasn't sent");
    down = false;
    await close();
    await open(Gallery, sample, "m-fang");
    onCard()!.click();
    await settle();
    expect(sent[1].text).toContain("Concept: Approved.\nWhy: Fine after all.");
    expect(onCard()).toBeUndefined();

    radio("defer");
    write("For me.");
    await click("Only save");
    expect(saved).toHaveLength(3);
    expect(sent).toHaveLength(2);
  } finally { project.coordinator_account_id = null; }
});

it("doesn't let anyone judge a picture that can't be shown", async () => {
  unreadable = true;
  await open(Gallery, sample, "m-iron");
  expect(text()).toContain("can't be shown");
  expect(text()).toContain("has to be on screen");
  expect(button("Save this decision").disabled).toBe(true);
});

it("shows a picture again after its files were read again at the same address", async () => {
  await open(Gallery, sample, "m-iron");
  expect(button("Save this decision").disabled).toBe(false);
  studio.snapshot = { ...sample };
  await settle();
  expect(target.querySelector(".stage img")!.classList).toContain("loaded");
  expect(button("Save this decision").disabled).toBe(false);
});

it("compares two versions side by side and before and after", async () => {
  await open(Gallery, sample, "m-knife-b");
  await click("Side by side");
  expect([...target.querySelectorAll(".stage img")].map(i => i.getAttribute("alt"))).toEqual(["Fang knife, first sketch", "Fang knife, simpler handle"]);
  await click("Before and after");
  expect(target.querySelector("[aria-label='Line between before and after']")).toBeTruthy();
  await click("Next picture");
  expect(studio.place.subject).toBe("m-iron");
});

it("plays the sample quest alone and together", async () => {
  await open(Quests);
  await click("Take the job");
  await click("Go alone");
  expect(button("Hold and clear").disabled).toBe(true);
  expect(text()).toContain("Needs “friend”. You get it from “Share it with a friend”.");
  for (const c of ["Hack through the briar", "Search the den", "Take the rope back", "Tell her what you saw"]) await click(c);
  expect(text()).toContain("The quest ends here.");
  await click("Step back");
  expect(button("Tell her what you saw")).toBeTruthy();
  await click("Start again");
  for (const c of ["Take the job", "Share it with a friend", "Hold and clear", "Search the roots", "Take the rope back", "Tell her what you saw"]) await click(c);
  expect(text()).toContain("The quest ends here.");
  await click("The flooded orchard");
  expect(studio.place).toMatchObject({ tab: "encyclopedia", subject: "trial" });
});

it("records and replaces a decision, and links its thread", async () => {
  projects.threads = { p: [{ id: "t12", project_id: "p", number: 12, title: "Reed work", kind: "worker" }] } as unknown as typeof projects.threads;
  saved = [{ id: "old", kind: "decision", subject: "craft", revision: "r", by: "Mara", created_at: 5, updated_at: 5, data: { verdict: "defer", scope: "design", reason: "Wait for the test.", thread: "T12" } }];
  await open(Decisions);
  const card = target.querySelector("#decision-old")!;
  [...card.querySelectorAll("button")].find(b => b.textContent === "T12")!.click();
  expect(app.view).toMatchObject({ kind: "thread", id: "t12", projectId: "p" });
  await click("Replace");
  expect(text()).toContain("can't be edited or deleted");
  radio("approve");
  write("The test went well.");
  await save();
  expect(saved[0]).toMatchObject({ subject: "craft", data: { verdict: "approve", scope: "design", supersedes: "old" } });
  expect(target.querySelector("#decision-old")!.textContent).toContain("Replaced by");
  expect(target.querySelector("#decision-old")!.textContent).not.toContain("Look and decide");
});

it("says what is missing in a project without any of this", async () => {
  const empty: Snapshot = { ...sample, records: [], edges: [], pages: [], media: [], quests: [], decisions: [] };
  for (const [view, words] of [[Gallery, "No pictures or videos came"], [Quests, "No quests came"], [Decisions, "Nothing has been decided yet"]] as const) {
    await open(view, empty);
    expect(text()).toContain(words);
    await close();
  }
  await open(Quests, { ...sample, quests: [] });
  expect(text()).toContain("no steps are recorded");
});
