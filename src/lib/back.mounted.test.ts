// @vitest-environment jsdom
// The header's Back button in the whole app, with the browser mock's projects.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import App from "../App.svelte";
import { api } from "./api.svelte";
import { trail } from "./back.svelte";
import { chat } from "./chat.svelte";
import { openPlan } from "./design/openPlan.svelte";
import { chatIn, forgetHistory } from "./historyCache";
import { projects } from "./projects.svelte";
import { app, type View } from "./state.svelte";

const page = (section: "chat" | "files" | "parking" | "design"): View => ({ kind: "project", id: "p1", section });
const button = () => document.querySelector<HTMLButtonElement>('header button[aria-label="Back"]')!;
const settle = async () => { for (let i = 0; i < 6; i++) { flushSync(); await new Promise(done => setTimeout(done, 5)); } };
const go = async (view: View) => { app.view = view; await settle(); };
const back = async () => { button().click(); await settle(); };
const named = (text: string, css = "main button") => [...document.querySelectorAll<HTMLButtonElement>(css)].find(b => b.textContent!.trim().startsWith(text))!;
const press = async (text: string, css?: string) => { named(text, css).click(); await settle(); };
const pressed = () => document.querySelector('.plan .bar .views [aria-pressed="true"]')?.textContent?.trim();

let shell: ReturnType<typeof mount>;
beforeEach(async () => {
  localStorage.clear();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.spyOn(app, "load").mockResolvedValue();
  projects.list = await api.projectsList();
  await projects.loadWorkers();
  forgetHistory(null);
  app.view = page("chat");
  app.rightOpen = false;
  shell = mount(App, { target: document.body });
  await settle();
});
afterEach(async () => {
  await unmount(shell);
  forgetHistory(null);
  app.mayLeave = null;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("returns through the pages in order, and is off at the first one", async () => {
  expect(button().disabled).toBe(true);
  await go(page("files"));
  await go({ kind: "settings", section: "accounts" });
  await go({ kind: "thread", id: "t1", projectId: "p1" });
  await back();
  expect(app.view.kind).toBe("settings");
  await back();
  expect(app.view).toEqual(page("files"));
  await back();
  expect(app.view).toEqual(page("chat"));
  expect(button().disabled).toBe(true);
});
it("doesn't count opening the same page again", async () => {
  await go(page("files"));
  await go(page("files"));
  await back();
  expect(app.view).toEqual(page("chat"));
});
it("passes over a worker that is gone", async () => {
  await go({ kind: "thread", id: "t1", projectId: "p1" });
  await go(page("files"));
  projects.threads = { ...projects.threads, p1: projects.threads.p1.filter(t => t.id !== "t1") };
  await back();
  expect(app.view).toEqual(page("chat"));
});
it("returns to the chat that Ask showed, and passes over one that was deleted", async () => {
  const open = vi.spyOn(chat, "open");
  app.view = { kind: "ask" };
  void chat.open("a");
  await settle();
  void chat.open("b");
  app.view = { kind: "ask" };
  await settle();
  await go(page("files"));
  await back();
  expect(chat.opened.id).toBe("b");
  await back();
  expect(open).toHaveBeenLastCalledWith("a", null);
  await go(page("files"));
  forgetHistory({ kind: "chat", id: "a" });
  await back();
  expect(app.view).toEqual(page("chat"));
});
it("passes over a chat that was linked to a project meanwhile", async () => {
  app.view = { kind: "ask" };
  void chat.open("moved");
  await settle();
  await go(page("files"));
  chatIn("moved", "p1");
  await back();
  expect(app.view).toEqual(page("chat"));
});
it("stays when unfinished work keeps its page open", async () => {
  await go(page("files"));
  app.mayLeave = () => Promise.resolve(false);
  await back();
  expect(app.view).toEqual(page("files"));
  app.mayLeave = () => true;
  await back();
  expect(app.view).toEqual(page("chat"));
});
it("steps through the Design Studio, also after leaving it", async () => {
  await go(page("design"));
  await vi.waitFor(async () => { await settle(); expect(named("Plan", ".studio nav button")).toBeTruthy(); }, 10_000);
  await press("Plan", ".studio nav button");
  await vi.waitFor(async () => { await settle(); expect(pressed()).toBe("Board"); });
  await press("Design tree");
  document.querySelector<HTMLButtonElement>(".node .face")!.click();
  await settle();
  const part = document.querySelector('aside[aria-label="Part"] h2')!.textContent;
  await go(page("files"));

  await back();
  await vi.waitFor(async () => { await settle(); expect(document.querySelector('aside[aria-label="Part"] h2')?.textContent).toBe(part); });
  await back();
  expect(pressed()).toBe("Design tree");
  expect(document.querySelector('aside[aria-label="Part"]')).toBeNull();
  await back();
  expect(pressed()).toBe("Board");
  await back();
  expect(trail.studio?.place.tab).toBe("home");
  await back();
  expect(app.view).toEqual(page("chat"));
  expect(button().disabled).toBe(true);
});
it("never leads to a part that was removed", async () => {
  await go(page("design"));
  await vi.waitFor(async () => { await settle(); expect(named("Plan", ".studio nav button")).toBeTruthy(); }, 10_000);
  await press("Plan", ".studio nav button");
  await vi.waitFor(async () => { await settle(); expect(pressed()).toBe("Board"); });
  await press("Design tree");
  const part = () => trail.plan?.spot.part ?? null;
  const open = async (i: number) => { document.querySelectorAll<HTMLButtonElement>(".node .face")[i].click(); await settle(); return part(); };
  const first = await open(0), second = await open(1);
  await open(0);
  await open(1);
  await press("Remove this part", "aside button");
  await press("Remove it", "aside button");
  await vi.waitFor(async () => { await settle(); expect(document.querySelector('aside[aria-label="Part"]')).toBeNull(); });
  expect((await api.designPlan("p1", false)).parts.some(p => p.id === second)).toBe(false);
  await back();
  expect(part()).toBe(first);
  await back();
  expect([part(), pressed()]).toEqual([null, "Design tree"]);
  await back();
  expect(pressed()).toBe("Board");
});
it("leaves a card open that was clicked while the plan was still being read", async () => {
  await go(page("design"));
  await vi.waitFor(async () => { await settle(); expect(named("Plan", ".studio nav button")).toBeTruthy(); }, 10_000);
  await press("Plan", ".studio nav button");
  await vi.waitFor(async () => { await settle(); expect(pressed()).toBe("Board"); });
  await go(page("files"));
  const plan = await api.designPlan("p1", false);
  // The feature list may read the plan too meanwhile.
  const reads: (() => void)[] = [];
  vi.spyOn(api, "designPlan").mockImplementation(() => new Promise(done => { reads.push(() => done(plan)); }));
  await back();
  const card = document.querySelector<HTMLButtonElement>("[data-card]")!;
  card.click();
  await settle();
  expect(trail.toPlan).toBeNull();
  reads.forEach(answer => answer());
  await settle();
  expect(trail.plan?.spot.card).toBe(card.dataset.card);
});
it("closing a card by hand is no step, and a link into the plan is one", async () => {
  const card = (await api.designPlan("p1", false)).cards[0].id;
  openPlan("p1", { card });
  const details = () => trail.plan?.spot.card;
  await vi.waitFor(async () => { await settle(); expect(details()).toBe(card); }, 10_000);
  await back();
  expect(app.view).toEqual(page("chat"));

  await go(page("design"));
  await vi.waitFor(async () => { await settle(); expect(trail.plan).toBeTruthy(); });
  document.querySelector<HTMLButtonElement>(`[data-card="${card}"]`)!.click();
  await settle();
  expect(details()).toBe(card);
  await press("Close", ".split aside button");
  await settle();
  expect(details()).toBeNull();
  await back();
  expect(app.view).toEqual(page("chat"));
});
