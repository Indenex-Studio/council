// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, tick, unmount } from "svelte";
import { invoke } from "@tauri-apps/api/core";
import ProjectChat from "../views/ProjectChat.svelte";
import { api, type Item, type Project, type ProjectChat as Snapshot, type Thread, type ThreadEvent, type Visual } from "./api.svelte";
import { closeTopLayer } from "./layers";
import { forgetHistory, historyCache, PAGE } from "./historyCache";
import { projectDraft } from "./projectDrafts.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

// Catch every IPC outside the explicitly requested reads and answers below.
vi.hoisted(() => Object.defineProperty(window, "__TAURI_INTERNALS__", { value: {}, configurable: true }));
vi.mock("@tauri-apps/api/core", async original => ({
  ...await original<typeof import("@tauri-apps/api/core")>(), invoke: vi.fn(),
}));
let threadEvent: (event: { payload: ThreadEvent }) => void;
let projectsChanged: () => void;
vi.mock("@tauri-apps/api/event", () => ({
  listen: async (name: string, cb: typeof threadEvent) => {
    if (name === "thread-event") threadEvent = cb;
    if (name === "projects-changed") projectsChanged = () => (cb as (event: { payload: unknown }) => void)({ payload: {} });
    return () => {};
  },
}));

const project = {
  id: "garden", name: "Spring print edition", coordinator_account_id: "lead", reviewer_account_id: null,
  both_reply: false,
} as Project;
const question: Item = {
  id: "question", thread_id: "coord", kind: "user", label: "You", text: "Is the index ready?",
  data: null, ref: null, status: null, created_at: 1,
};
const request: Item = {
  ...question, id: "request", kind: "approval", text: "Check print margins", status: "open", created_at: 2,
};
function snapshot(): Snapshot {
  return {
    coordinator: { id: "coord", kind: "coordinator", account_id: "lead", project_id: project.id,
      backend: "claude", generation: 1, status: "waiting_for_you" } as Thread,
    reviewer: null, coordinator_running: true, reviewer_running: false, decisions: [],
    items: [question, request], has_older: false, revision: "v1", unchanged: false,
  };
}

const target = document.createElement("main");
let chat: ReturnType<typeof mount>;
const field = () => target.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]')!;
const button = (label: string) => [...target.querySelectorAll("button")].find(b => b.textContent.trim() === label);
const toggle = (label: string) => target.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)!;
const settle = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  app.accounts = [{ id: "lead", name: "Lead", kind: "claude", folder: null }];
  app.view = { kind: "project", id: project.id, section: "chat" };
  document.body.append(target);
});
afterEach(async () => {
  await unmount(chat);
  target.remove();
  target.removeAttribute("style");
  forgetHistory(null);
  projects.threads = {};
  app.view = { kind: "ask" };
  app.accounts = [];
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  expect(invoke).not.toHaveBeenCalled();
});

it("keeps the same conversation, selection and attachments as the shell changes width and context opens", async () => {
  const read = vi.spyOn(api, "projectChat").mockResolvedValue(snapshot());
  const index = vi.spyOn(api, "indexList").mockResolvedValue({ items: [], categories: [], tags: [], unindexed: 0 });
  target.style.width = "760px";
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const input = field();
  input.focus();
  input.value = "Check page eight";
  input.dispatchEvent(new Event("input", { bubbles: true }));
  input.setSelectionRange(6, 10);
  projectDraft(project.id).pending.push({ id: "proof", url: "data:image/png;base64," });
  await tick();
  const scroll = target.querySelector<HTMLElement>(".scroll")!;
  const image = target.querySelector('img[alt="To send"]');
  expect(image).toBeTruthy();
  scroll.scrollTop = 72;
  // The shell owns Focus. Exercise its contract of resizing the same mounted chat.
  for (const width of ["1280px", "390px", "760px"]) {
    target.style.width = width;
    window.dispatchEvent(new Event("resize"));
    await tick();
    expect(document.activeElement).toBe(input);
    expect([input.selectionStart, input.selectionEnd]).toEqual([6, 10]);
    expect(target.querySelector(".scroll")).toBe(scroll);
    expect(scroll.scrollTop).toBe(72);
  }
  toggle("Seats").click();
  await tick();
  expect(toggle("Seats").getAttribute("aria-expanded")).toBe("true");
  expect(target.querySelector('[aria-label="Coordinator account"]')).toBeTruthy();
  toggle("Seats").click();
  await tick();
  const key = new KeyboardEvent("keydown", { key: "f", ctrlKey: true, cancelable: true });
  window.dispatchEvent(key);
  await settle();
  expect(key.defaultPrevented).toBe(true);
  expect(toggle("Index").getAttribute("aria-expanded")).toBe("true");
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Search this chat");
  expect(index).toHaveBeenCalledOnce();
  toggle("Index").click();
  await tick();
  expect(field()).toBe(input);
  expect(field().value).toBe("Check page eight");
  expect(target.querySelector('img[alt="To send"]')).toBe(image);
  expect(button("Approve")).toBeTruthy();
  expect(read).toHaveBeenCalledExactlyOnceWith(project.id, PAGE);
});

it.each(["Approve", "Deny"])("withholds cached actions until verified and sends only an explicit %s", async action => {
  historyCache.put(project.id, snapshot(), JSON.stringify([project.coordinator_account_id, null]));
  let finish!: (view: Snapshot) => void;
  const read = vi.spyOn(api, "projectChat").mockReturnValue(new Promise(resolve => { finish = resolve; }));
  const answer = vi.spyOn(api, "threadAnswer").mockResolvedValue(undefined);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(read).toHaveBeenCalledExactlyOnceWith(project.id, PAGE, "v1");
  expect(target.textContent).toContain(question.text);
  expect(button("Approve")).toBeUndefined();
  expect(button("Deny")).toBeUndefined();
  finish({ ...snapshot(), unchanged: true, items: [] });
  await settle();
  expect(answer).not.toHaveBeenCalled();
  button(action)!.click();
  await settle();
  expect(answer).toHaveBeenCalledExactlyOnceWith(request.thread_id, request.id, action === "Approve");
});

it.each(["previous account", "resumed seat", "expired request"])("never offers approval for a %s", async stale => {
  const view = snapshot();
  if (stale === "previous account") view.coordinator!.account_id = "old";
  if (stale === "resumed seat") view.coordinator!.status = "working";
  if (stale === "expired request") view.items[1] = { ...request, status: "expired" };
  vi.spyOn(api, "projectChat").mockResolvedValue(view);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(target.textContent).toContain(question.text);
  expect(button("Approve")).toBeUndefined();
  expect(button("Deny")).toBeUndefined();
});

it("keeps the visible question anchored when older history is prepended", async () => {
  const earlier = { ...question, id: "earlier", text: "First question", created_at: 0 };
  const read = vi.spyOn(api, "projectChat").mockResolvedValueOnce({ ...snapshot(), has_older: true })
    .mockResolvedValueOnce({ ...snapshot(), items: [earlier, question, request] });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const scroll = target.querySelector<HTMLElement>(".scroll")!;
  const row = scroll.querySelector<HTMLElement>('[data-item="question"]')!;
  // jsdom has no layout. The prepended content moves the first visible row by 120px.
  vi.spyOn(row, "getBoundingClientRect").mockImplementation(() =>
    new DOMRect(0, (scroll.querySelector('[data-item="earlier"]') ? 120 : 0) - scroll.scrollTop, 300, 40));
  button("Load older messages")!.click();
  await settle();
  expect(read).toHaveBeenLastCalledWith(project.id, 2 * PAGE);
  expect(scroll.textContent).toContain(earlier.text);
  expect(scroll.scrollTop).toBe(120);
  expect(row.getBoundingClientRect().top).toBe(0);
});

it("folds long decisions without clearing feedback or permitting a revisionless approval", async () => {
  const view = snapshot();
  view.decisions.push({
    id: "missing", project_id: project.id, thread_id: "coord", asked_by: "Layout",
    question: "Proof for page eight ".repeat(200), options: [], recommended: null, answer: null,
    ts: 42, images: [], signoff_for: "layout", signoff_sha: null, concept_only: false,
  });
  view.decisions.push({ ...view.decisions[0], id: "concept", concept_only: true });
  view.decisions.push({ ...view.decisions[0], id: "other", project_id: "another", signoff_sha: "unrelated" });
  vi.spyOn(api, "projectChat").mockResolvedValue(view);
  const answer = vi.spyOn(api, "decisionAnswer").mockResolvedValue(undefined);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const decisions = target.querySelectorAll(".decision");
  expect(decisions).toHaveLength(2);
  const approve = decisions[0].querySelector<HTMLButtonElement>("button.primary")!;
  expect(approve.disabled).toBe(true);
  approve.click();
  const feedback = decisions[0].querySelector("input")!;
  feedback.value = "Check the credits too";
  feedback.dispatchEvent(new Event("input", { bubbles: true }));
  const fold = target.querySelector<HTMLButtonElement>('[aria-label="Pending decisions"] > button')!;
  fold.click();
  await tick();
  expect(fold.getAttribute("aria-expanded")).toBe("false");
  fold.click();
  await tick();
  expect(decisions[0].querySelector("input")!.value).toBe("Check the credits too");
  expect(answer).not.toHaveBeenCalled();
  expect(button("Approve concept")?.disabled).toBe(false);
  expect(decisions[1].textContent).toContain("Publication requires separate approval");
  button("Request changes")!.click();
  await settle();
  expect(answer).toHaveBeenCalledExactlyOnceWith("missing", "Check the credits too");
});

it("picks a look with what should change about it, or none of them", async () => {
  const view = snapshot();
  const looks = [{ name: "Drizzle", note: "Cheap", images: ["a"] }, { name: "Mist", note: "", images: ["b", "c"] }];
  view.decisions.push({
    id: "rain", project_id: project.id, thread_id: "coord", asked_by: "Coordinator", question: "Which rain?", options: ["Drizzle", "Mist"],
    recommended: 1, answer: null, ts: 42, images: ["a", "b", "c"], signoff_for: null, signoff_sha: null, concept_only: false, looks, looks_for: "w",
  });
  vi.spyOn(api, "projectChat").mockResolvedValue(view);
  const answer = vi.spyOn(api, "decisionAnswer").mockResolvedValue(undefined);
  vi.spyOn(api, "visualGet").mockImplementation(async id => ({ id, mime: "image/png", before_id: null }) as Visual);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const card = target.querySelector<HTMLElement>(".decision")!;
  expect([...card.querySelectorAll(".look")].map(l => l.querySelectorAll(".thumb").length)).toEqual([1, 2]);
  const pick = (name: string) => card.querySelector<HTMLButtonElement>(`[aria-label="Pick ${name}"]`)!;
  pick("Drizzle").click();
  await settle();
  expect(answer).toHaveBeenLastCalledWith("rain", "Drizzle");
  button("None of these")!.click();
  await settle();
  expect(answer).toHaveBeenLastCalledWith("rain", "None of these.");
  const change = card.querySelector("input")!;
  change.value = " darker ";
  change.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  pick("Mist").click();
  await settle();
  // `CHANGE` in projects/looks.rs reads this form.
  expect(answer).toHaveBeenLastCalledWith("rain", "Mist\nChange: darker");
  button("None of these")!.click();
  await settle();
  expect(answer).toHaveBeenLastCalledWith("rain", "darker");
});

it("limits an in-flight permission to the first explicit answer", async () => {
  vi.spyOn(api, "projectChat").mockResolvedValue(snapshot());
  let finish!: () => void;
  const answer = vi.spyOn(api, "threadAnswer").mockReturnValue(new Promise(resolve => { finish = resolve; }));
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const approve = button("Approve")!;
  approve.click();
  button("Deny")!.click();
  await tick();
  expect(approve.disabled).toBe(true);
  expect(answer).toHaveBeenCalledExactlyOnceWith("coord", "request", true);
  finish();
  await settle();
});

it("reserves the keyboard inset only when the visual viewport shrinks without layout resize", async () => {
  const viewport = Object.assign(new EventTarget(), { height: window.innerHeight, offsetTop: 0, scale: 1 });
  vi.stubGlobal("visualViewport", viewport);
  vi.spyOn(api, "projectChat").mockResolvedValue(snapshot());
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const root = target.querySelector<HTMLElement>(".chat")!;
  field().focus();
  viewport.height -= 260;
  viewport.dispatchEvent(new Event("resize"));
  expect(root.style.marginBottom).toBe("260px");
  viewport.offsetTop = 40;
  viewport.dispatchEvent(new Event("scroll"));
  expect(root.style.marginBottom).toBe("220px");
  viewport.scale = 1.5;
  viewport.dispatchEvent(new Event("resize"));
  expect(root.style.marginBottom).toBe("0px");
  expect(document.activeElement).toBe(field());
});

// Heartbeat notifications are delivered individually on the coordinator's timeline.
const automatic = "Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while.";
function pushNote(n: number, suffix = automatic): Item {
  const sha = n.toString(16).padStart(40, "a");
  return {
    ...question, id: "push-" + n, kind: "note", label: "Council", created_at: new Date(2026, 4, 3, 12, n).getTime(),
    text: `[Council] Claude web thread ${n} pushed claude/index-${n} at ${sha}. ${suffix}`,
  };
}
const groups = () => [...target.querySelectorAll<HTMLDetailsElement>(".scroll details.worker-updates")];
const summaries = () => groups().map(g => g.querySelector("summary")!.textContent.trim());
const notices = () => [...target.querySelectorAll<HTMLElement>("details.worker-updates ol li[data-item]")];
async function toggleUpdates() {
  groups()[0].querySelector("summary")!.click();
  await settle();
}

it("groups pushes without an earlier reply and preserves the reader's choice across live arrivals", async () => {
  projects.threads = { [project.id]: [{ kind: "worker", number: 2, id: "layout", title: "Layout" } as Thread] };
  const read = vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [pushNote(1)] });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const append = (n: number) => threadEvent({ payload: { kind: "item", thread_id: "coord", item: pushNote(n) } });
  expect(summaries()).toEqual(["Worker updates (1)"]);
  append(2);
  await tick();
  expect(summaries()).toEqual(["Worker updates (2)"]);
  expect(groups()[0].open).toBe(false);
  expect(notices()).toHaveLength(0);
  expect(target.textContent).not.toContain("claude/index-1");
  await toggleUpdates();
  append(3);
  await tick();
  expect(groups()[0].open).toBe(true);
  expect(summaries()).toEqual(["Worker updates (3)"]);
  expect(notices().map(row => row.dataset.item)).toEqual(["push-1", "push-2", "push-3"]);
  const second = notices()[1];
  expect(second.textContent.replace(/\s+/g, " ")).toContain(pushNote(2).text);
  expect(second.querySelector("time")?.dateTime).toBe(new Date(pushNote(2).created_at).toISOString());
  expect(second.querySelector("a.thread-link")?.textContent).toBe("thread 2");
  expect(app.view).toEqual({ kind: "project", id: project.id, section: "chat" });
  await toggleUpdates();
  expect(notices()).toHaveLength(0);
  expect(read).toHaveBeenCalledOnce();
});

it("leaves uncertain checkpoints, errors and permissions visible between same-day runs", async () => {
  const checkpoint = "This may be a checkpoint. Confirm completion in Claude before review.";
  const blocked = { ...pushNote(7), text: "[Council] Thread 25 is blocked. The proof needs your permission." };
  const error: Item = { ...pushNote(6), kind: "error", text: "Could not read the branch" };
  const tomorrow = { ...pushNote(9), created_at: new Date(2026, 4, 4, 12).getTime() };
  const items = [
    { ...question, kind: "assistant" as const, text: "Checking margins" }, pushNote(1), pushNote(2),
    pushNote(3, checkpoint), pushNote(4), pushNote(5), error, blocked, { ...request, created_at: blocked.created_at },
    pushNote(8), tomorrow,
  ];
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(summaries()).toEqual(["Worker updates (2)", "Worker updates (2)", "Worker updates (1)", "Worker updates (1)"]);
  expect(notices()).toHaveLength(0);
  for (const text of ["Checking margins", checkpoint, error.text, "Thread 25 is blocked", request.text]) {
    expect(target.textContent).toContain(text);
  }
  expect(button("Approve")?.disabled).toBe(false);
  expect(button("Deny")?.disabled).toBe(false);
});

it("keeps only the expanded run open when an older page extends it at the front", async () => {
  const tail = [pushNote(3), { ...question, created_at: pushNote(4).created_at }, pushNote(5)];
  vi.spyOn(api, "projectChat").mockResolvedValueOnce({ ...snapshot(), items: tail, has_older: true })
    .mockResolvedValueOnce({ ...snapshot(), items: [pushNote(1), pushNote(2), ...tail] });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  await toggleUpdates();
  button("Load older messages")!.click();
  await settle();
  expect(groups().map(g => g.open)).toEqual([true, false]);
  expect(notices().map(row => row.dataset.item)).toEqual(["push-1", "push-2", "push-3"]);
});

it("finds a push in unloaded history and opens just its group at the matching item", async () => {
  const tail = [{ ...question, created_at: pushNote(3).created_at }, pushNote(4)];
  const read = vi.spyOn(api, "projectChat").mockResolvedValueOnce({ ...snapshot(), items: tail, has_older: true })
    .mockResolvedValue({ ...snapshot(), items: [pushNote(1), pushNote(2), ...tail] });
  vi.spyOn(api, "indexList").mockResolvedValue({ items: [], categories: [], tags: [], unindexed: 0 });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  toggle("Index").click();
  await settle();
  const search = target.querySelector<HTMLInputElement>('[aria-label="Search this chat"]')!;
  search.value = "claude/index-2";
  search.dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
  expect(notices()).toHaveLength(0);
  const result = target.querySelector<HTMLButtonElement>(".cindex .list button")!;
  expect(result.textContent).toContain(search.value);
  // jsdom lacks both scroll methods. Only the notice list and the conversation may move:
  // scrollIntoView would scroll the shell too.
  const scroll = vi.fn();
  const intoView = vi.fn();
  HTMLElement.prototype.scrollTo = scroll;
  HTMLElement.prototype.scrollIntoView = intoView;
  try {
    result.click();
    await settle();
    expect(read).toHaveBeenLastCalledWith(project.id, undefined);
    expect(groups().map(g => g.open)).toEqual([true, false]);
    expect(notices().map(row => row.dataset.item)).toEqual(["push-1", "push-2"]);
    expect(notices().map(row => row.classList.contains("flash"))).toEqual([false, true]);
    expect(scroll.mock.contexts).toEqual([groups()[0].querySelector("ol"), target.querySelector(".scroll")]);
    expect(intoView).not.toHaveBeenCalled();
  } finally {
    Reflect.deleteProperty(HTMLElement.prototype, "scrollTo");
    Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
  }
});

it("lists the newest 200 replies however many worker notices match, and still finds each notice", async () => {
  const pushes = Array.from({ length: 230 }, (_, i) => pushNote(i + 1));
  const start = pushes[0].created_at;
  // More than fits, all older than the burst and matching the same words as every notice.
  const written = Array.from({ length: 205 }, (_, i): Item => ({
    ...question, id: "written-" + (i + 1), kind: i % 2 ? "user" : "assistant", label: i % 2 ? "You" : "Claude",
    text: `Reply ${i + 1}: Claude web thread pushed`, created_at: start - 205 + i,
  }));
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [...written, ...pushes] });
  vi.spyOn(api, "indexList").mockResolvedValue({ items: [], categories: [], tags: [], unindexed: 0 });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  toggle("Index").click();
  await settle();
  const results = async (q: string) => {
    const search = target.querySelector<HTMLInputElement>('[aria-label="Search this chat"]')!;
    search.value = q;
    search.dispatchEvent(new Event("input", { bubbles: true }));
    await tick();
    return [...target.querySelectorAll<HTMLElement>(".cindex .list .t")].map(row => row.textContent);
  };
  const all = await results("claude web thread pushed");
  // Newest first: the newest 200 of each. The burst takes nothing from the replies.
  expect(all.filter(text => text.startsWith("Reply"))).toEqual(written.slice(-200).reverse().map(i => i.text));
  expect(all.filter(text => !text.startsWith("Reply"))).toHaveLength(200);
  expect(all.findIndex(text => text.startsWith("Reply"))).toBe(200);
  // The oldest notice is past the limit above. Its branch, commit and thread each still find it.
  for (const q of ["claude/index-1 at", "a".repeat(39) + "1", "thread 1 pushed claude/index-1"]) {
    const found = await results(q);
    expect(found.some(text => text.includes("claude/index-1 at")), q).toBe(true);
  }
  // Without a search, only your own messages are listed, up to the same limit.
  expect(await results("")).toEqual(written.filter(i => i.kind === "user").reverse().map(i => i.text));
});

it("keeps a large batch with its coordinator and preserves keyboard access on narrow screens", async () => {
  const pushes = Array.from({ length: 48 }, (_, i) => pushNote(i + 1));
  const reply: Item = { ...question, id: "reply", kind: "assistant", created_at: pushes[0].created_at - 1 };
  const items = [reply, ...pushes, request];
  const read = vi.spyOn(api, "projectChat").mockImplementation(async (_, limit) => ({
    ...snapshot(), items: limit ? items.slice(-limit) : items, has_older: !!limit && items.length > limit,
  }));
  projects.threads = { [project.id]: [{ kind: "worker", number: 2, id: "layout", title: "Layout" } as Thread] };
  target.style.width = "320px";
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(read.mock.calls.map(call => call[1])).toEqual([PAGE, PAGE * 2]);
  expect(summaries()).toEqual(["Worker updates (48)"]);
  const batch = groups()[0];
  expect(batch.previousElementSibling?.getAttribute("data-item")).toBe("reply");
  const summary = batch.querySelector("summary")!;
  summary.focus();
  await toggleUpdates();
  const list = batch.querySelector("ol")!;
  expect(list.tabIndex).toBe(0);
  const link = list.querySelector("a")!;
  link.focus();
  for (const width of ["1280px", "760px", "320px"]) {
    target.style.width = width;
    window.dispatchEvent(new Event("resize"));
    await tick();
    expect(document.activeElement).toBe(link);
    expect(groups()[0]).toBe(batch);
    expect(button("Approve")?.disabled).toBe(false);
  }
  const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  link.dispatchEvent(escape);
  expect(escape.defaultPrevented).toBe(true);
  await settle();
  expect(document.activeElement).toBe(summary);
  expect(batch.open).toBe(false);
  expect(notices()).toHaveLength(0);
  expect(read).toHaveBeenCalledTimes(2);
});

it("never folds lookalikes from people, partial notices or additional instructions", async () => {
  const exact = pushNote(1);
  const messages: Partial<Item>[] = [
    { kind: "user" }, { kind: "assistant" }, { kind: "system" }, { label: "Claude" },
    { text: exact.text + " Please approve." }, { text: exact.text + "\nBlocked on a question." },
    { text: exact.text.replace("Council starts", "Council may start") },
    { text: exact.text.replace(/a{39}1/, "abc123") }, { text: exact.text.replace("[Council] ", "") },
    { status: "failed" }, { data: { warning: true } }, { ref: "other" }, { created_at: 0 },
  ];
  const items = messages.map((change, n) => ({ ...exact, id: "manual-" + n, ...change }));
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [exact, ...items, pushNote(2)] });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(summaries()).toEqual(["Worker updates (1)", "Worker updates (1)"]);
  expect(target.querySelectorAll(".scroll .note")).toHaveLength(items.length - 2);
  expect(target.querySelector(".scroll .user")?.textContent).toContain("Claude web thread 1");
  expect(target.querySelector(".scroll .assistant")?.textContent).toContain("Claude web thread 1");
  expect(target.textContent).toContain("Blocked on a question.");
});

it("keeps a focused link in the first page when a live burst exceeds the cache window", async () => {
  const items = [pushNote(1)];
  projects.threads = { [project.id]: [{ kind: "worker", number: 1, id: "index", title: "Index" } as Thread] };
  vi.spyOn(api, "projectChat").mockImplementation(async (_, limit) => ({
    ...snapshot(), items: items.slice(-(limit ?? items.length)), has_older: !!limit && items.length > limit,
  }));
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  await toggleUpdates();
  const link = target.querySelector<HTMLAnchorElement>("details a.thread-link")!;
  link.focus();
  for (let n = 2; n <= 67; n++) {
    const item = pushNote(n);
    items.push(item);
    threadEvent({ payload: { kind: "item", thread_id: "coord", item } });
  }
  await tick();
  expect(document.activeElement).toBe(link);
  await vi.advanceTimersByTimeAsync(120);
  expect(summaries()).toEqual(["Worker updates (67)"]);
  expect(notices()).toHaveLength(67);
  expect(document.activeElement).toBe(link);
});

it("replies to one message, shows what a sent reply answers, and keeps the reply when sending fails", async () => {
  const answer: Item = { ...question, id: "answer", kind: "assistant", label: "Claude", text: "**Two** options:\n- Offset\n- Riso", created_at: 3 };
  const sent: Item = { ...question, id: "sent", text: "the second", created_at: 4,
    data: { reply_to: { id: "question", from: "You", text: question.text } } };
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [question, answer, sent] });
  const send = vi.spyOn(api, "projectChatSend").mockRejectedValueOnce(new Error("offline")).mockResolvedValue(undefined);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const replyOn = (id: string) => target.querySelector<HTMLButtonElement>(`[data-item="${id}"] button[title="Reply to this message"]`)!;
  const quote = () => target.querySelector<HTMLElement>('.composer [aria-label="Replying to"]');
  expect(target.querySelector('[data-item="sent"] [aria-label="In reply to"]')?.textContent?.replace(/\s+/g, " ").trim()).toBe("You Is the index ready?");

  replyOn("answer").click();
  await tick();
  expect(quote()?.textContent?.replace(/\s+/g, " ").trim()).toBe("Coordinator Two options: Offset Riso");
  expect(document.activeElement).toBe(field());
  // Escape closes what opened last: the Index first, then the reply. The words stay.
  field().value = "Riso";
  field().dispatchEvent(new Event("input", { bubbles: true }));
  vi.spyOn(api, "indexList").mockResolvedValue({ items: [], categories: [], tags: [], unindexed: 0 });
  toggle("Index").click();
  await settle();
  field().focus();
  const escape = async () => {
    const key = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
    window.addEventListener("keydown", closeTopLayer, { once: true });
    field().dispatchEvent(key);
    await settle();
    return [key.defaultPrevented, toggle("Index").getAttribute("aria-expanded"), !!quote(), field().value];
  };
  expect(await escape()).toEqual([true, "false", true, "Riso"]);
  expect(await escape()).toEqual([true, "false", false, "Riso"]);
  expect(await escape()).toEqual([false, "false", false, "Riso"]);

  replyOn("answer").click();
  await tick();
  toggle("Send").click();
  await settle();
  expect(quote()).toBeTruthy();
  expect(field().value).toBe("Riso");
  toggle("Send").click();
  await settle();
  expect(quote()).toBeNull();
  expect(field().value).toBe("");
  const args = ["garden", "Riso", [], ["lead", null, false], expect.any(String), "answer"];
  expect(send.mock.calls).toEqual([args, args]);
  expect(send.mock.calls[1][4]).toBe(send.mock.calls[0][4]);
});

it("shows shared images in the chat, and a before and after as two that open for comparison", async () => {
  const image = (id: string, text: string, data: object): Item =>
    ({ ...question, id, kind: "image", label: "Coordinator", text, data: { visual: id, kind: "progress", mime: "image/png", before: null, ...data } });
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [question, image("menu", "The new menu", { worker: 12 }), image("after", "Railing", { before: "old" })] });
  const get = vi.spyOn(api, "visualGet").mockImplementation(async id => ({ id, project_id: project.id, mime: "image/png", before_id: "old" }) as Awaited<ReturnType<typeof api.visualGet>>);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const single = target.querySelector('[data-item="menu"]')!;
  expect(single.textContent).toContain("Coordinator shared a progress update from T12");
  expect([...single.querySelectorAll("img")].map(i => i.src)).toEqual([expect.stringContaining("menu")]);
  const pair = target.querySelector('[data-item="after"]')!;
  expect([...pair.querySelectorAll("img")].map(i => i.src)).toEqual([expect.stringContaining("old"), expect.stringContaining("after")]);
  expect(get.mock.calls.map(([id]) => id)).toEqual(["after", "old"]);
  button("Compare before and after")!.click();
  expect(app.view).toEqual({ kind: "project", id: project.id, section: "visuals", visual: "after" });
});

it("says when a before can't be loaded or was removed, instead of showing the after alone", async () => {
  const after: Item = { ...question, id: "after", kind: "image", label: "Coordinator", text: "Railing", data: { visual: "after", kind: "progress", mime: "image/png", before: "old" } };
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [question, after] });
  const get = vi.spyOn(api, "visualGet").mockRejectedValue(new Error("offline"));
  // An older Council deletes the before but keeps the link to it.
  const list = vi.spyOn(api, "visualsList").mockResolvedValue([]);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const row = target.querySelector('[data-item="after"]')!;
  expect(row.querySelectorAll("img")).toHaveLength(1);
  expect(row.textContent).toContain("couldn't be loaded");
  get.mockImplementation(async id => {
    if (id === "old") throw new Error("no visual old");
    return { id, project_id: project.id, mime: "image/png", before_id: "old" } as Awaited<ReturnType<typeof api.visualGet>>;
  });
  button("Retry")!.click();
  await settle();
  expect(list).toHaveBeenCalledOnce();
  expect(row.textContent).toContain("was removed");
  expect(row.querySelectorAll("img")).toHaveLength(1);
  expect(button("Compare before and after")).toBeUndefined();
});

it("gives a before and after their room before their details arrive, so an opened chat stays at its end", async () => {
  const after: Item = { ...question, id: "after", kind: "image", label: "Coordinator", text: "Railing", data: { visual: "after", kind: "progress", mime: "image/png", before: "old" } };
  vi.spyOn(api, "projectChat").mockResolvedValue({ ...snapshot(), items: [question, after] });
  let arrive = () => {};
  const details = new Promise<void>(r => (arrive = r));
  vi.spyOn(api, "visualGet").mockImplementation(async id => {
    await details;
    return { id, project_id: project.id, mime: "image/png", before_id: id === "after" ? "old" : null } as Awaited<ReturnType<typeof api.visualGet>>;
  });
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const row = target.querySelector('[data-item="after"]')!;
  const parts = () => [...row.querySelectorAll("figure, img, .compare")];
  const waiting = parts();
  expect(waiting).toHaveLength(5);
  expect(button("Compare before and after")!.disabled).toBe(true);
  arrive();
  await settle();
  expect(button("Compare before and after")!.disabled).toBe(false);
  // The same elements, not new ones that could change the row's height.
  expect(parts()).toEqual(waiting);
  expect(parts().every((e, i) => e === waiting[i])).toBe(true);
});

it("says that the coordinator is out of usage, when it is back and what goes on meanwhile", async () => {
  const until = Date.now() + 90 * 60_000;
  const view = snapshot();
  view.coordinator!.status = "usage_limit";
  view.items = [question];
  view.out_of_usage = { until };
  vi.spyOn(api, "projectChat").mockResolvedValue(view);
  const worker = (id: string, status: string) => ({ id, project_id: project.id, kind: "worker", status }) as Thread;
  projects.threads = { [project.id]: [worker("a", "working"), worker("b", "cloud_pending"), worker("c", "queued"), worker("d", "done")] };
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  const out = () => target.querySelector(".out")?.textContent ?? "";
  expect(out()).toContain("The coordinator is out of usage");
  expect(out()).toContain(`around ${new Date(until).toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`);
  expect(out()).toContain("Workers: 2 running, 1 queued. They go on without it.");
  // A paused project's coordinator doesn't come back by itself.
  view.out_of_usage = { until, paused: true };
  projectsChanged();
  await settle();
  expect(out()).toContain("This project is paused. The coordinator comes back once you resume it");
  expect(out()).not.toMatch(/by itself|go on without it/);
  view.out_of_usage = { until, paused: false };
  projectsChanged();
  await settle();
  expect(out()).toContain("It comes back by itself");
  // It goes away at that time, also when nothing else happens.
  await vi.advanceTimersByTimeAsync(91 * 60_000);
  expect(out()).toBe("");
});

it("takes messages and images while a working coordinator keeps the history from being verified", async () => {
  // The read that follows each permission request never returns here, as on a slow, busy project.
  vi.spyOn(api, "projectChat").mockResolvedValueOnce(snapshot()).mockReturnValue(new Promise(() => {}));
  vi.spyOn(api, "chatImageAdd").mockResolvedValue("shot");
  const send = vi.spyOn(api, "projectChatSend").mockRejectedValueOnce(new Error("offline")).mockResolvedValue(undefined);
  chat = mount(ProjectChat, { target, props: { project } });
  await settle();
  expect(button("Approve")).toBeTruthy();
  threadEvent({ payload: { kind: "item", thread_id: "coord", item: { ...request, id: "next", created_at: 3 } } });
  await vi.advanceTimersByTimeAsync(200);
  expect(button("Approve")).toBeUndefined(); // an answer still waits for a fresh read
  expect(target.querySelector<HTMLButtonElement>(".attach")!.disabled).toBe(false);

  const draft = projectDraft(project.id);
  const paste = Object.assign(new Event("paste", { bubbles: true, cancelable: true }), {
    clipboardData: { items: [], files: [new File(["x"], "shot.png", { type: "image/png" })], types: ["Files"], getData: () => "" },
  });
  vi.useRealTimers(); // FileReader needs them
  field().dispatchEvent(paste);
  await vi.waitFor(() => expect(draft.pending).toHaveLength(1));
  field().value = "Use this cover";
  field().dispatchEvent(new Event("input", { bubbles: true }));
  await tick();
  expect(toggle("Send").disabled).toBe(false);
  toggle("Send").click();
  await vi.waitFor(() => expect(target.textContent).toContain("offline"));
  expect([draft.text, draft.pending.length]).toEqual(["Use this cover", 1]); // a refused message stays
  await tick();
  field().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await vi.waitFor(() => expect(draft.text).toBe(""));
  expect(draft.pending).toHaveLength(0);
  expect(send).toHaveBeenLastCalledWith("garden", "Use this cover", ["shot"], ["lead", null, false], expect.any(String), undefined);
});
