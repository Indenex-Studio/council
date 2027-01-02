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
  vi.spyOn(api, "parkedMoveMany").mockImplementation(async (_, ids, status) => { const some = cards.filter(c => ids.includes(c.id)); some.forEach(c => (c.status = status)); return some.length; });
  vi.spyOn(api, "parkedDeleteMany").mockImplementation(async (_, ids) => { const n = cards.length; cards = cards.filter(c => !ids.includes(c.id)); return n - cards.length; });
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

it("leads back to the assistant, whose chat belongs to no project", async () => {
  await unmount(view);
  cards = [idea("helped", { by_label: "Assistant", source_kind: "thread", source_id: "elsewhere" })];
  view = mount(ParkingLot, { target: root, props: { project } });
  await settle();
  await click("Original conversation", card("helped"));
  expect(app.view).toEqual({ kind: "assistant" });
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
  await click("Delete", rows()[0]);
  expect(question().textContent).toContain("Delete “Idea old” for good?");
  await click("Delete", question());
  expect(api.parkedDeleteMany).toHaveBeenCalledWith("p", ["old"]);

  await click("More", card("new"));
  await click("Pick up", card("new"));
  expect(api.projectChatSend).toHaveBeenCalledWith("p", expect.stringContaining("Planting calendar"));
  expect(cards.find(c => c.id === "new")!.status).toBe("doing");
  expect(app.view).toEqual({ kind: "project", id: "p", section: "chat" });
});

const box = (label: string) => root.querySelector<HTMLInputElement>(`input[aria-label="${label}"]`)!;
const tickBox = async (label: string) => { box(label).click(); await settle(); };
const search = async (text: string) => {
  const f = box("Search ideas");
  f.value = text;
  f.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
};
const question = () => document.querySelector<HTMLElement>("dialog.ask")!;
const bar = () => root.querySelector<HTMLElement>(".bulk")!;

it("finds ideas by words, sender and age", async () => {
  cards.push(idea("fresh", { title: "Coordinator retries", created_at: Date.now() }), idea("stale", { detail: "how the COORDINATOR retries" }));
  projects.parkedTick++;
  await settle();
  await search("coordinator retries");
  expect(heading()[0]).toBe("Parked · 2");
  const age = root.querySelector<HTMLSelectElement>('[aria-label="Age"]')!;
  age.selectedIndex = 3;
  age.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(card("fresh")).toBeNull();
  expect(card("stale")).toBeTruthy();
  await search("");
  await click("Coordinator");
  expect([...root.querySelectorAll("[data-card]")].map(c => c.getAttribute("data-card"))).toEqual(["seat"]);
});

it("drops the selected ideas at once and puts each back where it was", async () => {
  await click("Select");
  await tickBox("Select Idea mine");
  await tickBox("Select Idea seat");
  expect(bar().textContent).toContain("2 selected");
  await click("Drop", bar());
  expect(api.parkedMoveMany).toHaveBeenCalledWith("p", ["mine", "seat"], "dropped");
  expect(root.textContent).toContain("Dropped 2 ideas.");
  expect(card("mine")).toBeNull();
  await click("Undo");
  expect(cards.map(c => c.status)).toEqual(["parked", "parked", "next", "doing", "dropped"]);
  await tickBox("Select all in Parked");
  await click("Move to", bar());
  await click("Next", bar());
  expect(heading().slice(0, 2)).toEqual(["Parked · 0", "Next · 3"]);
});

it("never touches a selected idea that the filters or the closed dropped list hide", async () => {
  await click("Select");
  await click("Select all 4", bar());
  await search("caught");
  expect(bar().textContent).toContain("1 selected");
  await click("Delete", bar());
  expect(question().textContent).toContain("Delete “Idea caught” for good?");
  await click("Delete", question());
  expect(api.parkedDeleteMany).toHaveBeenCalledWith("p", ["caught"]);
  expect(cards.map(c => c.id)).toEqual(["mine", "seat", "moved", "old"]);
});

it("deletes nothing until its own question is answered, whatever window.confirm does", async () => {
  // What Tauri puts in its place in the desktop app.
  const native = vi.fn(async () => true);
  vi.stubGlobal("confirm", native);
  await click("Select");
  await click("Select all 4", bar());
  await click("Delete", bar());
  expect(question().textContent).toContain("Delete 4 ideas for good?");
  expect(api.parkedDeleteMany).not.toHaveBeenCalled();
  await click("Cancel", question());
  expect(question()).toBeNull();
  expect(document.activeElement).toBe(find("Delete", bar()));
  expect(api.parkedDeleteMany).not.toHaveBeenCalled();
  expect(bar().textContent).toContain("4 selected");
  await click("Show dropped");
  await click("Delete all 1 for good");
  expect(api.parkedDeleteMany).not.toHaveBeenCalled();
  await click("Delete", question());
  expect(api.parkedDeleteMany).toHaveBeenCalledExactlyOnceWith("p", ["old"]);
  expect(native).not.toHaveBeenCalled();
  vi.unstubAllGlobals();
});

it("leaves an idea that was moved again since where it is on Undo", async () => {
  await click("Select");
  await tickBox("Select Idea mine");
  await tickBox("Select Idea seat");
  await click("Drop", bar());
  cards.find(c => c.id === "mine")!.status = "done";
  await click("Undo");
  expect(cards.filter(c => c.id === "mine" || c.id === "seat").map(c => c.status)).toEqual(["done", "next"]);
});

it("keeps the selection when a bulk change fails, and Escape ends selecting", async () => {
  await click("Select");
  await tickBox("Select Idea mine");
  vi.mocked(api.parkedMoveMany).mockRejectedValueOnce("offline");
  await click("Drop", bar());
  expect(root.querySelector('[role="alert"]')!.textContent).toBe("offline");
  expect(bar().textContent).toContain("1 selected");
  expect(closeTopLayer(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }))).toBe(true);
  await settle();
  expect(bar()).toBeNull();
  expect(document.activeElement).toBe(find("Select"));
});

it("draws a page of a long list but selects all of it", async () => {
  cards = Array.from({ length: 3635 }, (_, i) => idea("n" + i));
  projects.parkedTick++;
  await settle();
  expect(root.querySelectorAll("[data-card]").length).toBe(50);
  await click("Show 50 more");
  expect(root.querySelectorAll("[data-card]").length).toBe(100);
  await click("Select");
  await click("Select all 3,635", bar());
  await click("Drop", bar());
  expect(vi.mocked(api.parkedMoveMany).mock.calls[0][1].length).toBe(3635);
  await click("Show dropped");
  expect(root.querySelectorAll("li").length).toBe(50);
});
