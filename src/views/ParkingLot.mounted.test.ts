// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import { api, type Parked, type Project, type Thread } from "../lib/api.svelte";
import { app } from "../lib/state.svelte";
import { projects } from "../lib/projects.svelte";
import { closeTopLayer } from "../lib/layers";
import ParkingLot from "./ParkingLot.svelte";

const root = document.createElement("main");
const project = { id: "p", name: "Print", coordinator_account_id: "a" } as Project;
const idea = (id: string, extra: Partial<Parked> = {}): Parked => ({ id, project_id: "p", title: "Idea " + id, detail: "", status: "parked",
  source_kind: null, source_id: null, source_item: null, by_label: "You", created_at: 1, updated_at: 1, ...extra });
let cards: Parked[];
let view: ReturnType<typeof mount>;
const card = (id: string) => root.querySelector<HTMLElement>(`[data-card="${id}"]`)!;
const find = (name: string, within: Element = root) => [...within.querySelectorAll("button")]
  .find(b => b.textContent.trim().startsWith(name) || b.getAttribute("aria-label")?.startsWith(name))!;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); await tick(); };
const click = async (name: string, within?: Element) => {
  const b = find(name, within);
  b.focus();
  b.click();
  await settle();
};
const heading = () => [...root.querySelectorAll("h2")].map(h => h.textContent);

beforeEach(async () => {
  document.body.append(root);
  cards = [
    idea("mine", { source_kind: "thread", source_id: "t" }),
    idea("caught", { by_label: "Caught automatically", source_kind: "thread", source_id: "gone" }),
    idea("seat", { by_label: "Coordinator", source_kind: "thread", source_id: "c", status: "next" }),
    idea("moved", { source_kind: "chat", source_id: "elsewhere", status: "doing" }),
    idea("old", { status: "dropped" }),
  ];
  vi.spyOn(api, "parkedList").mockImplementation(async () => cards.map(c => ({ ...c })));
  vi.spyOn(api, "parkedUpdate").mockImplementation(async (id, title, detail, status) => Object.assign(cards.find(c => c.id === id)!, { title, detail, status }));
  vi.spyOn(api, "parkedAdd").mockImplementation(async (_, title, detail) => { cards.unshift(idea("new", { title, detail })); return cards[0]; });
  vi.spyOn(api, "parkedDelete").mockImplementation(async id => { cards = cards.filter(c => c.id !== id); });
  vi.spyOn(api, "projectChatSend").mockResolvedValue(undefined as never);
  vi.spyOn(api, "threadsList").mockResolvedValue([{ id: "t" }, { id: "c" }] as Thread[]);
  vi.spyOn(api, "projectGroupChats").mockResolvedValue([]);
  projects.threads = { p: [{ id: "t", number: 4, title: "Index" } as Thread] };
  projects.groupChats = {};
  app.view = { kind: "project", id: "p", section: "parking" };
  view = mount(ParkingLot, { target: root, props: { project } });
  await settle();
});
afterEach(async () => {
  await unmount(view);
  root.remove();
  projects.threads = {};
  projects.groupChats = {};
  app.view = { kind: "ask" };
  vi.restoreAllMocks();
});

it("shows every idea with counts, and tells the user's own from the ones Council caught", async () => {
  expect(heading()).toEqual(["Parked · 2", "Next · 1", "Doing · 1", "Done · 0"]);
  expect(card("mine").textContent).toContain("My idea");
  expect(card("seat").textContent).toContain("From Coordinator");
  await click("Possibly missed");
  expect(heading()[0]).toBe("Parked · 1");
  expect(card("mine")).toBeNull();
  expect(card("caught")).toBeTruthy();
  await click("My ideas");
  expect(card("caught")).toBeNull();
  expect(card("seat")).toBeNull();
});

it("opens the original conversation and says when it is gone", async () => {
  expect(card("caught").textContent).toContain("Original conversation unavailable");
  expect(card("moved").textContent).toContain("Original conversation unavailable");
  await click("Original conversation", card("seat"));
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
  await click("Original conversation", card("mine"));
  expect(app.view).toEqual({ kind: "thread", id: "t", projectId: "p" });
});

it("moves by keyboard, keeps focus on the moved card and closes a menu with one Escape", async () => {
  await click("Move", card("mine"));
  expect([...card("mine").querySelectorAll(".list button")].map(b => b.textContent)).toEqual(["Next", "Doing", "Done"]);
  const key = new KeyboardEvent("keydown", { key: "Escape", cancelable: true });
  expect(closeTopLayer(key)).toBe(true);
  await settle();
  expect(root.querySelector(".list")).toBeNull();
  expect(document.activeElement).toBe(find("Move", card("mine")));
  await click("Move", card("mine"));
  await click("Done", card("mine"));
  expect(api.parkedUpdate).toHaveBeenCalledWith("mine", "Idea mine", "", "done");
  expect(root.querySelector('[aria-label="Done"] [data-card="mine"]')).toBeTruthy();
  expect(document.activeElement).toBe(find("Move", card("mine")));
});

it("adds, edits, picks up, drops, restores and deletes", async () => {
  await click("+ Add idea");
  const field = root.querySelector<HTMLInputElement>('[aria-label="Idea"]')!;
  field.value = "Fold-out calendar";
  field.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  await click("Park", root.querySelector("form")!);
  expect(card("new").textContent).toContain("Fold-out calendar");

  await click("More", card("new"));
  await click("Edit", card("new"));
  const name = card("new").querySelector("input")!;
  name.value = "Planting calendar";
  name.dispatchEvent(new Event("input", { bubbles: true }));
  vi.mocked(api.parkedUpdate).mockRejectedValueOnce("offline");
  await click("Save", card("new"));
  expect(card("new").querySelector("input")!.value).toBe("Planting calendar");
  await click("Save", card("new"));
  expect(card("new").querySelector("h3")!.textContent).toBe("Planting calendar");

  await click("More", card("new"));
  await click("Drop", card("new"));
  expect(card("new")).toBeNull();
  await click("Show dropped · 2");
  const rows = () => [...root.querySelectorAll("li")];
  await click("Restore", rows().find(r => r.textContent!.includes("Planting"))!);
  expect(card("new")).toBeTruthy();
  vi.stubGlobal("confirm", () => true);
  await click("Delete", rows()[0]);
  vi.unstubAllGlobals();
  expect(api.parkedDelete).toHaveBeenCalledWith("old");

  await click("More", card("new"));
  await click("Pick up", card("new"));
  expect(api.projectChatSend).toHaveBeenCalledWith("p", expect.stringContaining("Planting calendar"));
  expect(cards.find(c => c.id === "new")!.status).toBe("doing");
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
});
