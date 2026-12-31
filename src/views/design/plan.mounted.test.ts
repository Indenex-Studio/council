// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { api, type Project } from "../../lib/api.svelte";
import type { Lane, Part, Plan, PlanCard, Recent, RecentItem } from "../../lib/design/plan";
import { Studio } from "../../lib/design/studio.svelte";
import { summaries } from "../../lib/design/planSummary.svelte";
import { planLink } from "../../lib/design/openPlan.svelte";
import { app } from "../../lib/state.svelte";
import { features } from "../../lib/features.svelte";
import { trail } from "../../lib/back.svelte";
import PlanView from "./Plan.svelte";

const project = { id: "p", name: "Sample" } as Project;
const target = document.createElement("main");
let shown: ReturnType<typeof mount> | undefined;
const card = (number: number, lane: Lane, title: string, part: string | null): PlanCard => ({
  id: "c" + number, number, title, url: null, kind: "issue", open: true, lane, column: null, reason: "", category: null, tags: [], assignees: [], workers: [], waiting: null, part, updated_at: number });
const part = (id: string, parent: string | null, title: string): Part => ({ id, parent, kind: "System", title, summary: "", by: "You", updated_at: 1 });
const plan = (more: Partial<Plan> = {}): Plan => ({
  auto: true, problem: null, board: { title: "Sample", url: "https://github.com/orgs/example/projects/1", repo: "example/sample" }, columns: ["Todo", "Done"],
  lanes: { planned: "Todo", progress: null, testing: null, done: "Done" }, cards: [card(1, "planned", "Rain sounds", "marsh"), card(2, "done", "Reed baskets", null)],
  docs: [], parts: [part("world", null, "The reed country"), part("marsh", "world", "The marsh")], log: [], fetched_at: Date.now(), ...more });
const settle = async () => { await new Promise(done => setTimeout(done, 30)); flushSync(); };
async function show(p: Plan) {
  vi.spyOn(api, "designPlan").mockResolvedValue(p);
  vi.spyOn(api, "visualsList").mockResolvedValue([]);
  shown = mount(PlanView, { target, props: { studio: new Studio("p"), project } });
  await settle();
}
const button = (text: string) => [...target.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent!.trim()).startsWith(text))!;
const press = async (text: string) => { button(text).click(); await settle(); };
const type = (el: HTMLInputElement, value: string) => { el.value = value; el.dispatchEvent(new Event("input", { bubbles: true })); flushSync(); };
const drag = async (from: Element, to: Element) => {
  const send = (el: Element, name: string) => { const e = new Event(name, { bubbles: true, cancelable: true }); el.dispatchEvent(e); flushSync(); return e; };
  send(from, "dragstart");
  const taken = send(to, "dragover").defaultPrevented;
  if (taken) send(to, "drop"); else send(from, "dragend");
  await settle();
  return taken;
};
const node = (title: string) => [...target.querySelectorAll(".node")].find(n => n.querySelector("strong")!.textContent === title)!;

beforeEach(() => { document.body.append(target); localStorage.clear(); });
afterEach(() => { features.projectId = features.plan = null; delete summaries.p; if (shown) void unmount(shown); shown = undefined; vi.restoreAllMocks(); target.remove(); });

it("plans what was asked for, then asks the coordinator to start on it", async () => {
  await show(plan());
  const add = vi.spyOn(api, "designPlanAdd").mockResolvedValue({ number: 3, plan: plan({ cards: [card(3, "planned", "Night market", null)] }) });
  const start = vi.spyOn(api, "designPlanStart").mockResolvedValue();
  type(target.querySelector("#plan-ask")!, "  Night market ");
  await press("Plan and start");
  expect(add).toHaveBeenCalledWith("p", { title: "Night market", body: "", category: null, tags: [] });
  expect(start).toHaveBeenCalledWith("p", 3);
  expect(target.querySelector(".card strong")!.textContent).toBe("Night market");
});
it("keeps the text when the card couldn't be saved", async () => {
  await show(plan());
  vi.spyOn(api, "designPlanAdd").mockRejectedValue("GitHub said no");
  const start = vi.spyOn(api, "designPlanStart");
  const input = target.querySelector<HTMLInputElement>("#plan-ask")!;
  type(input, "Night market");
  await press("Plan and start");
  expect(input.value).toBe("Night market");
  expect(target.querySelector("[role=alert]")!.textContent).toContain("GitHub said no");
  expect(start).not.toHaveBeenCalled();
});
it("doesn't ask for a start on a card that has no issue yet", async () => {
  await show(plan());
  vi.spyOn(api, "designPlanAdd").mockResolvedValue({ number: null, plan: plan() });
  const start = vi.spyOn(api, "designPlanStart");
  type(target.querySelector("#plan-ask")!, "Night market");
  await press("Plan and start");
  expect(start).not.toHaveBeenCalled();
  expect(target.querySelector(".said")!.textContent).toContain("as soon as that works");
});
it("moves a part by dragging it, but never into something inside it", async () => {
  await show(plan());
  await press("Design tree");
  const save = vi.spyOn(api, "designPlanPartSave").mockResolvedValue(plan());
  expect(await drag(node("The reed country"), node("The marsh"))).toBe(false);
  expect(save).not.toHaveBeenCalled();
  expect(await drag(node("The marsh"), target.querySelector(".map")!)).toBe(true);
  expect(save).toHaveBeenCalledWith("p", { id: "marsh", parent: "" });
});
it("files a card in the part it is dropped on", async () => {
  await show(plan());
  await press("Design tree");
  const file = vi.spyOn(api, "designPlanFile").mockResolvedValue(plan({ cards: [card(2, "done", "Reed baskets", "world")] }));
  await drag(target.querySelector(".loose .leaf")!, node("The reed country"));
  expect(file).toHaveBeenCalledWith("p", { number: 2 }, "world");
  expect(target.querySelector(".loose")).toBeNull();
  expect(node("The reed country").textContent).toContain("All 1 completed");
});
it("opens the branches that hold what is looked for, and closes them again after", async () => {
  await show(plan());
  await press("Design tree");
  await press("Close The reed country");
  expect(node("The marsh")).toBeUndefined();
  const find = target.querySelector<HTMLInputElement>("[aria-label='Find in the design']")!;
  type(find, "rain");
  expect(node("The marsh")).toBeDefined();
  type(find, "");
  expect(node("The marsh")).toBeUndefined();
});
it("adds a part inside another, and opens it", async () => {
  await show(plan());
  await press("Design tree");
  node("The marsh").querySelector<HTMLElement>(".face")!.click();
  await settle();
  await press("Add a part inside");
  const save = vi.spyOn(api, "designPlanPartSave").mockResolvedValue(plan({ parts: [...plan().parts, part("new", "marsh", "Herons")] }));
  type(target.querySelector("aside input")!, "Herons");
  await press("Save");
  expect(save).toHaveBeenCalledWith("p", { title: "Herons", kind: "System", summary: "", parent: "marsh" });
  expect(target.querySelector("aside h2")!.textContent).toBe("Herons");
});
it("moves a card dropped in another row to that lane and that part", async () => {
  await show(plan());
  const rows = target.querySelector<HTMLInputElement>(".rows input")!;
  rows.click();
  await settle();
  const move = vi.spyOn(api, "designPlanMove").mockResolvedValue(plan({ cards: [card(1, "planned", "Rain sounds", "marsh"), card(2, "planned", "Reed baskets", null)] }));
  const file = vi.spyOn(api, "designPlanFile").mockResolvedValue(plan());
  const find = (title: string) => [...target.querySelectorAll(".card")].find(c => c.textContent!.includes(title))!;
  expect(await drag(find("Reed baskets"), find("Rain sounds"))).toBe(true);
  expect(move).toHaveBeenCalledWith("p", "c2", "planned");
  expect(file).toHaveBeenCalledWith("p", { number: 2 }, "marsh");
});
it("explains what is missing when there is no board", async () => {
  await show(plan({ board: null, cards: [], parts: [], problem: "GitHub isn't connected" }));
  expect(target.textContent).toContain("GitHub isn't connected");
  expect(target.querySelector("#plan-ask")).toBeNull();
});
it("gives up a card that never reached GitHub", async () => {
  await show(plan({ cards: [{ ...card(1, "planned", "Rain sounds", null), id: "w", number: null, kind: "waiting", waiting: "Not on GitHub yet: refused" }] }));
  target.querySelector<HTMLElement>(".card")!.click();
  await settle();
  const drop = vi.spyOn(api, "designPlanDrop").mockResolvedValue(plan({ cards: [] }));
  await press("Don't add it");
  expect(drop).toHaveBeenCalledWith("p", "w");
  expect(target.querySelector(".details")).toBeNull();
});

it("goes to the card or the part that a link names, once", async () => {
  planLink.to = { projectId: "p", part: "marsh" };
  await show(plan());
  expect(node("The marsh").classList.contains("open")).toBe(true);
  expect(planLink.to).toBeNull();
  planLink.to = { projectId: "other", card: "c1" };
  await settle();
  expect(planLink.to, "left for that project").not.toBeNull();
  planLink.to = { projectId: "p", card: "c2" };
  await settle();
  expect(target.textContent).toContain("#2");
  expect(button("Close")).toBeTruthy();
});

const details = () => target.querySelector<HTMLElement>("aside[aria-label=Card]");
const leaf = (title: string) => [...target.querySelectorAll<HTMLButtonElement>(".leaf")].find(l => l.querySelector("span")!.textContent === title)!;

it("opens a card beside the design tree, and files it there", async () => {
  const file = vi.spyOn(api, "designPlanFile").mockResolvedValue(plan({ cards: [card(1, "planned", "Rain sounds", "marsh"), card(2, "done", "Reed baskets", "marsh")] }));
  await show(plan());
  await press("Design tree");
  leaf("Reed baskets").click();
  await settle();
  expect(target.querySelector(".map")).not.toBeNull();
  expect(details()!.querySelector("h2")!.textContent).toBe("Reed baskets");
  expect(document.activeElement).toBe(details()!.querySelector("h2"));
  const part = [...details()!.querySelectorAll("select")].at(-1)!;
  part.value = "marsh";
  part.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(file).toHaveBeenCalledWith("p", { number: 2 }, "marsh");
  expect(target.querySelector(".loose")).toBeNull();
  expect(details()).not.toBeNull();
  [...details()!.querySelectorAll("button")].find(b => b.textContent === "Close")!.click();
  await settle();
  expect(details()).toBeNull();
  // It is drawn again in its part, and the focus goes there.
  expect(document.activeElement).toBe(leaf("Reed baskets"));
});
it("keeps a card open beside the tree after a link to a part, when the tree is drawn again", async () => {
  planLink.to = { projectId: "p", part: "marsh" };
  await show(plan());
  leaf("Reed baskets").click();
  await settle();
  expect(target.querySelectorAll("aside")).toHaveLength(1);
  await press("Show on the board");
  await press("Design tree");
  expect(details()!.querySelector("h2")!.textContent).toBe("Reed baskets");
  [...details()!.querySelectorAll("button")].find(b => b.textContent === "Close")!.click();
  await settle();
  expect(target.querySelector("aside[aria-label=Part] h2")!.textContent).toBe("The marsh");
});
it("comes back to the part that a card was opened from", async () => {
  await show(plan());
  await press("Design tree");
  node("The marsh").querySelector<HTMLButtonElement>(".face")!.click();
  await settle();
  target.querySelector<HTMLButtonElement>("aside[aria-label=Part] ul button")!.click();
  await settle();
  expect(target.querySelectorAll("aside")).toHaveLength(1);
  expect(details()!.querySelector("h2")!.textContent).toBe("Rain sounds");
  details()!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await settle();
  expect(target.querySelector("aside[aria-label=Part] h2")!.textContent).toBe("The marsh");
  leaf("Rain sounds").click();
  await settle();
  node("The reed country").querySelector<HTMLButtonElement>(".face")!.click();
  await settle();
  expect([...target.querySelectorAll("aside h2")].map(h => h.textContent)).toEqual(["The reed country"]);
});
it("shows a card on the board from the tree, however far down it is and whatever is filtered", async () => {
  await show(plan({ cards: Array.from({ length: 60 }, (_, i) => card(i + 1, "planned", "Card " + (i + 1), null)) }));
  type(target.querySelector<HTMLInputElement>(".find")!, "Card 1");
  await press("Design tree");
  leaf("Card 58").click();
  await settle();
  await press("Show on the board");
  expect(target.querySelector(".card.selected strong")!.textContent).toBe("Card 58");
  expect(target.querySelector<HTMLInputElement>(".find")!.value).toBe("");
  expect(details()).not.toBeNull();
  expect(document.activeElement).toBe(target.querySelector(".card.selected"));
});
it("keeps the focus on the page when the closed card isn't drawn any more", async () => {
  await show(plan());
  await press("Design tree");
  leaf("Rain sounds").click();
  await settle();
  await press("Close all");
  details()!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  await settle();
  expect(document.activeElement).toBe(button("Design tree"));
});
it("keeps the focus on the page when a waiting card is given up", async () => {
  vi.spyOn(api, "designPlanDrop").mockResolvedValue(plan());
  await show(plan({ cards: [{ ...card(9, "planned", "Lanterns", null), kind: "waiting", waiting: "GitHub can't be reached" }] }));
  target.querySelector<HTMLButtonElement>(".card")!.click();
  await settle();
  await press("Don't add it");
  expect(details()).toBeNull();
  expect(document.activeElement).toBe(button("Board"));
});
it("opens a card beside the activity list", async () => {
  await show(plan({ log: [{ id: 1, number: 2, title: "Reed baskets", text: "Testing → Completed", why: "", by: "Council", at: 1 }] }));
  await press("Activity");
  target.querySelector<HTMLButtonElement>(".log .link")!.click();
  await settle();
  expect(target.querySelector(".log")).not.toBeNull();
  expect(details()!.querySelector("h2")!.textContent).toBe("Reed baskets");
});

const draftPlan = () => plan({ docs: [{ id: "d", title: "Baskets", version: 1, author: "You", updated_at: 1, cards: [], behind: null, part: null }] });
const area = () => target.querySelector("textarea[rows='22']") as HTMLTextAreaElement | null;
const write = (el: HTMLTextAreaElement | HTMLInputElement, value: string) => type(el as HTMLInputElement, value);
const go = async (to: object) => { planLink.to = { projectId: "p", ...to }; await settle(); };
it("keeps a design doc that is being written when a link or another view takes its place", async () => {
  vi.spyOn(api, "designPlanDoc").mockResolvedValue("Old text");
  await show(draftPlan());
  const leave: [string, () => Promise<void>][] = [["a part link", () => go({ part: "marsh" })], ["a card link", () => go({ card: "c1" })], ["a board link", () => go({})],
    ["a doc link", () => go({ doc: "other" })], ["a view", () => press("Activity")], ["the docs button", () => press("Design docs")],
    ["another page", async () => { await unmount(shown!); shown = undefined; await show(draftPlan()); }]];
  for (const [by, away] of leave) {
    await go({ doc: "d" });
    if (!area()) await press("Edit");
    write(area()!, "New text, then " + by);
    await away();
    expect(area(), by).toBeNull();
    expect(button("Design docs").textContent, by).toContain("1 not saved");
    await press("Design docs");
    [...target.querySelectorAll("button")].find(b => b.textContent!.includes("Go on writing"))!.click();
    await settle();
    expect(area()?.value, by).toBe("New text, then " + by);
  }
  await press("Cancel");
  expect(area()).toBeNull();
  expect(button("Design docs").textContent).not.toContain("not saved");
});
it("keeps a new doc until it is saved, and forgets one that nobody wrote in", async () => {
  await show(plan());
  await press("Design docs");
  await press("New doc");
  await go({ part: "marsh" });
  expect(button("Design docs").textContent).not.toContain("not saved");
  await press("Design docs");
  await press("New doc");
  write(target.querySelector<HTMLInputElement>(".edit input")!, "Lanterns");
  write(area()!, "They glow");
  await go({ card: "c1" });
  await press("Design docs");
  [...target.querySelectorAll("button")].find(b => b.textContent!.includes("Go on writing"))!.click();
  await settle();
  const save = vi.spyOn(api, "designPlanDocSave").mockResolvedValue(plan());
  await press("Save as a new version");
  expect(save).toHaveBeenCalledWith("p", { id: null, title: "Lanterns", text: "They glow", number: null });
  expect(button("Design docs").textContent).not.toContain("not saved");
});
it("keeps what was written about a part when a link or a view takes its place", async () => {
  await show(plan());
  const summary = () => target.querySelector<HTMLTextAreaElement>("aside form textarea");
  for (const away of [() => go({ part: "marsh" }), () => go({ part: "world" }), () => go({ card: "c1" }), () => press("Board")]) {
    await go({ part: "marsh" });
    if (!summary()) await press("Change");
    write(summary()!, "Reeds and mist");
    await away();
    await go({ part: "marsh" });
    expect(summary()?.value).toBe("Reeds and mist");
  }
  await press("Cancel");
  expect(summary()).toBeNull();
  await press("Add a part");
  write(target.querySelector<HTMLInputElement>("aside form input")!, "The mill");
  await go({ part: "marsh" });
  expect(summary()).toBeNull();
  await press("Go on with the new part");
  expect(target.querySelector<HTMLInputElement>("aside form input")!.value).toBe("The mill");
  await press("Cancel");
});
it("doesn't open a linked part again after it was closed", async () => {
  await show(plan());
  await go({ part: "marsh" });
  const closeSide = [...target.querySelectorAll<HTMLButtonElement>("aside button")].find(b => b.textContent === "Close");
  closeSide?.click();
  await settle();
  await press("Board");
  await press("Design tree");
  expect(target.querySelector("aside")).toBeNull();
});
it("draws a linked card that is far down its lane, and shows the whole board for a link to it", async () => {
  await show(plan({ cards: Array.from({ length: 60 }, (_, i) => card(i + 1, "planned", "Card " + (i + 1), null)) }));
  type(target.querySelector<HTMLInputElement>(".find")!, "nothing");
  await go({});
  expect(target.querySelectorAll(".card")).toHaveLength(25);
  const last = [...Array(60)].map((_, i) => "c" + (i + 1)).find(id => !target.querySelector(`[data-card="${id}"]`))!;
  await go({ card: last });
  expect(target.querySelector(`.card[data-card="${last}"]`)).not.toBeNull();
});
it("keeps what is written while an earlier save is still under way", async () => {
  let done!: (p: Plan) => void;
  const slow = () => new Promise<Plan>(r => { done = r; });
  const made = { ...draftPlan().docs[0], id: "made", title: "Lanterns" };
  vi.spyOn(api, "designPlanDoc").mockResolvedValue("Old text");
  const save = vi.spyOn(api, "designPlanDocSave").mockImplementation(slow);
  await show(draftPlan());
  await press("Design docs");
  await press("New doc");
  write(target.querySelector<HTMLInputElement>(".edit input")!, "Lanterns");
  write(area()!, "They glow");
  await press("Save as a new version");
  await go({ part: "marsh" });
  await go({ doc: "new" });
  write(area()!, "They glow at night");
  done(plan({ docs: [...draftPlan().docs, made] }));
  await settle();
  expect(area()?.value).toBe("They glow at night");
  await press("Save as a new version");
  expect(save).toHaveBeenLastCalledWith("p", { id: "made", title: "Lanterns", text: "They glow at night", number: null });
  done(plan({ docs: [...draftPlan().docs, { ...made, version: 2 }] }));
  await settle();
  expect(area(), "saved, with nothing written since").toBeNull();

  const part = vi.spyOn(api, "designPlanPartSave").mockImplementation(slow);
  const summary = () => target.querySelector<HTMLTextAreaElement>("aside form textarea");
  await go({ part: "marsh" });
  await press("Change");
  write(summary()!, "Reeds");
  await press("Save");
  write(summary()!, "Reeds and mist");
  done(plan());
  await settle();
  expect(summary()?.value).toBe("Reeds and mist");
  await press("Save");
  expect(part).toHaveBeenLastCalledWith("p", expect.objectContaining({ id: "marsh", summary: "Reeds and mist" }));
  done(plan());
  await settle();
  expect(summary()).toBeNull();
});
it("clears only its own draft when the page belongs to another project, or is gone, once the save is through", async () => {
  // The page reads its project from Council, which has moved on by the time that the save answers.
  let at: Project | undefined = project, done!: (p: Plan) => void;
  const other = { id: "q", name: "Other" } as Project;
  const slow = () => new Promise<Plan>(r => { done = r; });
  const open = async (p: Project) => {
    if (shown) await unmount(shown);
    at = p;
    shown = mount(PlanView, { target, props: { studio: new Studio(p.id), get project() { return at!; } } });
    await settle();
  };
  vi.spyOn(api, "designPlan").mockImplementation(async () => plan());
  vi.spyOn(api, "visualsList").mockResolvedValue([]);
  vi.spyOn(api, "designPlanDocSave").mockImplementation(slow);
  vi.spyOn(api, "designPlanPartSave").mockImplementation(slow);
  const field = (s: string) => target.querySelector<HTMLInputElement>(s)!;
  const doc = async (title: string) => { await press("Design docs"); await press("New doc"); write(field(".edit input"), title); write(area()!, title + " text"); };
  const part = async (title: string) => { await press("Design tree"); await press("Add a part"); write(field("aside form input"), title); };

  await open(other);
  await doc("Of the other");
  await part("Other part");
  await open(project);
  await doc("Lanterns");
  await press("Save as a new version");
  await open(other);
  done(plan());
  await settle();
  expect(button("Design docs").textContent).toContain("1 not saved");
  await open(project);
  expect(button("Design docs").textContent, "it was saved").not.toContain("not saved");
  await part("The mill");
  await press("Save");
  await open(other);
  done(plan());
  await settle();
  await press("Design tree");
  await press("Go on with the new part");
  expect(field("aside form input").value).toBe("Other part");
  await press("Cancel");

  // Gone altogether: another page of Council.
  await open(project);
  await doc("Lanterns");
  await press("Save as a new version");
  await unmount(shown!);
  shown = undefined;
  at = undefined;
  done(plan());
  await settle();
  await open(project);
  await part("The kiln");
  // An error here would be unhandled, and Vitest fails the run for that.
  await press("Save");
  await unmount(shown!);
  shown = undefined;
  at = undefined;
  done(plan({ parts: [...plan().parts, { ...plan().parts[0], id: "kiln", title: "The kiln" }] }));
  await settle();
  await open(project);
  expect(button("Design docs").textContent).not.toContain("not saved");
  await open(other);
  await press("Design docs");
  [...target.querySelectorAll("button")].find(b => b.textContent!.includes("Go on writing"))!.click();
  await settle();
  await press("Cancel");
});
it("doesn't take a new doc or part for the one that is still being saved", async () => {
  let done!: (p: Plan) => void;
  const slow = () => new Promise<Plan>(r => { done = r; });
  const saveDoc = vi.spyOn(api, "designPlanDocSave").mockImplementation(slow), savePart = vi.spyOn(api, "designPlanPartSave").mockImplementation(slow);
  const field = (s: string) => target.querySelector<HTMLInputElement>(s)!;
  await show(plan());
  await press("Design docs");
  await press("New doc");
  write(field(".edit input"), "First");
  write(area()!, "First text");
  await press("Save as a new version");
  await press("Cancel");
  await press("New doc");
  write(field(".edit input"), "Second");
  write(area()!, "Second text");
  done(plan({ docs: [{ ...draftPlan().docs[0], id: "first", title: "First" }] }));
  await settle();
  expect(area()?.value).toBe("Second text");
  await press("Save as a new version");
  expect(saveDoc).toHaveBeenLastCalledWith("p", { id: null, title: "Second", text: "Second text", number: null });
  done(plan());
  await settle();

  await press("Design tree");
  await press("Add a part");
  write(field("aside form input"), "First part");
  await press("Save");
  await press("Cancel");
  await press("Add a part");
  write(field("aside form input"), "Second part");
  done(plan({ parts: [...plan().parts, part("first", null, "First part")] }));
  await settle();
  await press("Save");
  expect(savePart.mock.lastCall![1]).toMatchObject({ title: "Second part" });
  expect(savePart.mock.lastCall![1].id).toBeUndefined();
  done(plan());
  await settle();
});
it("opens a card on GitHub, and says so when that fails", async () => {
  const url = "https://github.com/example/sample/issues/1";
  await show(plan({ cards: [{ ...card(1, "planned", "Rain sounds", null), url }] }));
  const open = vi.spyOn(api, "openGithub").mockRejectedValue("your desktop couldn't open it");
  target.querySelector<HTMLElement>(".card button, button.card")!.click();
  await settle();
  await press("Open on GitHub");
  expect(open).toHaveBeenCalledWith(url);
  expect(app.error).toBe("It didn't open: your desktop couldn't open it");
  app.error = null;
});

it("shows the plan that the feature list has until its own arrives, and follows a link in the new one", async () => {
  let arrive!: (p: Plan) => void;
  vi.spyOn(api, "designPlan").mockImplementationOnce(() => new Promise(done => (arrive = done))).mockResolvedValue(plan({ cards: [card(9, "planned", "Night market", null)] }));
  vi.spyOn(api, "visualsList").mockResolvedValue([]);
  features.projectId = "p";
  features.plan = plan();
  planLink.to = { projectId: "p", card: "c9" };
  shown = mount(PlanView, { target, props: { studio: new Studio("p"), project } });
  await settle();
  expect(target.textContent).toContain("Rain sounds");
  // The card is newer than what is shown, so the link waits for it.
  expect(planLink.to).not.toBeNull();
  arrive(plan({ cards: [card(9, "planned", "Night market", null)] }));
  await settle();
  expect(target.textContent).not.toContain("Rain sounds");
  expect(planLink.to).toBeNull();
  expect(target.querySelector(".card.selected")!.textContent).toContain("Night market");
});

it("goes Back to a card only once the page has read its own plan", async () => {
  let arrive!: (p: Plan) => void;
  vi.spyOn(api, "designPlan").mockImplementationOnce(() => new Promise(done => (arrive = done))).mockResolvedValue(plan({ cards: [card(9, "planned", "Night market", null)] }));
  vi.spyOn(api, "visualsList").mockResolvedValue([]);
  features.projectId = "p";
  features.plan = plan();
  const back = { projectId: "p", spot: { view: "board", card: "c9", part: null, doc: null } };
  trail.toPlan = back;
  shown = mount(PlanView, { target, props: { studio: new Studio("p"), project } });
  await settle();
  // The copy on screen is older. Until the page's own plan is here, it neither goes there nor reports a spot.
  expect(trail.toPlan).toEqual(back);
  expect(trail.plan).toBeNull();
  arrive(plan({ cards: [card(9, "planned", "Night market", null)] }));
  await settle();
  expect(trail.toPlan).toBeNull();
  expect(trail.plan?.spot.card).toBe("c9");
  expect(target.querySelector(".card.selected")!.textContent).toContain("Night market");
});

it("shows the phases with their goals, and opens a card and a goal from there", async () => {
  await show(plan({ parts: [part("one", null, "Phase 1: First playable"), part("marsh", "one", "The marsh"), part("two", null, "Phase 2: The market")], cards: [card(1, "planned", "Rain sounds", "marsh"), card(2, "done", "Reed baskets", "one"), card(3, "done", "Old boat", null)] }));
  await press("Phases");
  const phases = [...target.querySelectorAll(".phase")];
  expect(phases.map(p => p.querySelector(".title")!.textContent)).toEqual(["Phase 1First playable", "Phase 2The market"]);
  expect(phases.map(p => p.querySelector(".meter b")!.textContent)).toEqual(["1 of 2 completed", "No cards yet"]);
  expect(target.querySelector(".loose")!.textContent).toContain("Old boat");
  target.querySelector<HTMLElement>("[data-card=c1]")!.click(); await settle();
  expect(target.querySelector(".beside, aside")!.textContent).toContain("Rain sounds");
  await press("The marsh");
  expect(button("Design tree").getAttribute("aria-pressed")).toBe("true");
});

const item = (more: Partial<RecentItem>): RecentItem => ({ card: null, thread: null, number: null, title: "", worked: null, completed: null, pushed: null, at: Date.now(), ...more });
const happened = (items: RecentItem[], problem: string | null = null): Recent => ({ since: 0, until: Date.now(), items, problem });
it("sums up what was worked on, completed and pushed in the time that was chosen", async () => {
  await show(plan());
  const read = vi.spyOn(api, "designPlanRecent").mockResolvedValue(happened([
    item({ card: "c1", number: 1, title: "Rain sounds", worked: { at: 1, workers: [4, 6], said: "It rains now" }, pushed: { at: 1, times: 3, merged: null } }),
    item({ card: "c2", number: 2, title: "Reed baskets", completed: { at: 1, why: "Pull request 9 was merged" }, pushed: { at: 1, times: 0, merged: 9 } }),
    item({ thread: "t9", title: "Look around", worked: { at: 1, workers: [9], said: "" } }),
    item({ thread: "t8", title: "Faster checks", pushed: { at: 1, times: 1, merged: 12 } }),
  ], "GitHub is slow"));
  await press("Recent work");
  expect(read).toHaveBeenLastCalledWith("p", 60);
  expect([...target.querySelectorAll(".facts button")].map(b => b.textContent)).toEqual(["2Worked on", "1Completed", "2Merged", "3Pushed"]);
  const text = target.querySelector("ol")!.textContent!;
  for (const t of ["It rains now", "Pushed 3 times", "T4, T6", "#1 · The marsh", "Merged #9", "Not on the board"]) expect(text).toContain(t);
  expect(target.querySelector(".warn")!.textContent).toBe("GitHub is slow");
  target.querySelectorAll<HTMLElement>(".facts button")[1].click(); await settle();
  expect([...target.querySelectorAll("ol .top strong")].map(e => e.textContent)).toEqual(["Reed baskets"]);
  // Merged work counts there whether or not its card is completed.
  target.querySelectorAll<HTMLElement>(".facts button")[2].click(); await settle();
  expect([...target.querySelectorAll("ol .top strong")].map(e => e.textContent)).toEqual(["Reed baskets", "Faster checks"]);
  await press("15 minutes");
  expect(read).toHaveBeenLastCalledWith("p", 15);
  const own = target.querySelector<HTMLInputElement>(".times input")!;
  own.value = "99999"; own.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  expect([read.mock.lastCall, own.value]).toEqual([["p", 1440], "1440"]);
  own.value = ""; own.dispatchEvent(new Event("change", { bubbles: true })); await settle();
  expect(own.value).toBe("1440");
});
it("keeps the newest answer when an older one comes late, and opens a worker that has no card", async () => {
  await show(plan());
  let late!: (r: Recent) => void;
  vi.spyOn(api, "designPlanRecent").mockImplementation((_, m) => m === 60 ? new Promise(done => { late = done; }) : Promise.resolve(happened([item({ thread: "t9", title: "New", worked: { at: 1, workers: [9], said: "" } })])));
  await press("Recent work");
  await press("30 minutes");
  late(happened([item({ thread: "t1", title: "Old" })])); await settle();
  expect(target.querySelector("ol .top strong")!.textContent).toBe("New");
  target.querySelector<HTMLElement>("ol button")!.click(); await settle();
  expect(app.view).toEqual({ kind: "thread", id: "t9", projectId: "p" });
});
it("shows the cards in a card, goes between them, and adds one", async () => {
  const river = card(5, "progress", "River life", null), inner = [{ ...card(6, "done", "Fish", null), under: 5 }, { ...card(7, "planned", "Boats", null), under: 5, pulls: ["https://github.com/example/sample/pull/9"] }];
  const p = plan({ cards: [river, ...inner] });
  await show(p);
  vi.spyOn(api, "designEvidence").mockResolvedValue([]);
  const onBoard = (n: number) => target.querySelector<HTMLElement>(`[data-card=c${n}]`)!;
  expect(onBoard(5).textContent).toContain("1 of 2 cards completed");
  expect(onBoard(7).textContent).toContain("In #5 River life");
  onBoard(5).click();
  await settle();
  const add = vi.spyOn(api, "designPlanAdd").mockResolvedValue({ number: 8, plan: p });
  type(target.querySelector("[aria-label='A card to put in it']")!, " Nets ");
  target.querySelector<HTMLFormElement>("aside form.split")!.requestSubmit();
  await settle();
  expect(add).toHaveBeenCalledWith("p", { title: "Nets", body: "", category: null, tags: [], under: 5 });
  await press("#7 Boats");
  expect(target.querySelector("aside h2")!.textContent).toBe("Boats");
  expect(target.querySelector("aside")!.textContent).toContain("#9");
  await press("#5 River life");
  expect(target.querySelector("aside h2")!.textContent).toBe("River life");
});

it("writes a summary only when it is asked for, and keeps it while the reader looks elsewhere", async () => {
  await show(plan());
  vi.spyOn(api, "designPlanRecent").mockResolvedValue(happened([item({ card: "c1", number: 1, title: "Rain sounds", worked: { at: 1, workers: [4], said: "" } })]));
  let answer!: (s: Awaited<ReturnType<typeof api.designPlanSummary>>) => void;
  const ask = vi.spyOn(api, "designPlanSummary").mockImplementation(() => new Promise(done => { answer = done; }));
  await press("Recent work");
  await press("15 minutes");
  expect(ask).not.toHaveBeenCalled();
  await press("Summarize the last 15 minutes");
  expect(button("Summarizing…").disabled).toBe(true);
  // It is written while another view is open, and a new time doesn't ask again.
  await press("Phases");
  answer({ text: "**Finished**\n- It rains now (#1)", account: "Claude", since: 0, until: Date.now(), cards: 1, left_out: 2, problem: null }); await settle();
  await press("Recent work");
  await press("4 hours");
  const text = target.querySelector(".summary")!.textContent!;
  for (const t of ["It rains now (#1)", "The last 15 minutes, written just now by Claude", "2 older ones didn't fit"]) expect(text).toContain(t);
  expect(ask.mock.calls).toEqual([["p", 15]]);
});
it("says why a summary couldn't be written, and keeps the last one", async () => {
  await show(plan());
  vi.spyOn(api, "designPlanRecent").mockResolvedValue(happened([item({ card: "c1", number: 1, title: "Rain sounds", worked: { at: 1, workers: [4], said: "" } })]));
  const ask = vi.spyOn(api, "designPlanSummary").mockResolvedValueOnce({ text: "It rains now", account: "Claude", since: 0, until: Date.now(), cards: 1, left_out: 0, problem: null }).mockRejectedValue("Every account is at its usage limit right now");
  await press("Recent work");
  await press("Summarize the last hour");
  await press("Summarize the last hour");
  expect(ask).toHaveBeenCalledTimes(2);
  expect(target.querySelector(".summary [role=alert]")!.textContent).toContain("usage limit");
  expect(target.querySelector(".summary .text")!.textContent).toContain("It rains now");
});
it("offers no summary when nothing happened", async () => {
  await show(plan());
  vi.spyOn(api, "designPlanRecent").mockResolvedValue(happened([]));
  await press("Recent work");
  expect(target.querySelector(".summary")).toBeNull();
});
