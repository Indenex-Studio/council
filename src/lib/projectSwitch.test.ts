// @vitest-environment jsdom
import { beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import { api, type Item, type Project, type ProjectChat, type WorkerRow, type Thread, type ThreadEvent } from "./api.svelte";
import { PAGE } from "./historyCache";

beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
});

let reconnect: () => void;
let emit: (e: ThreadEvent) => void;

vi.mock("./api.svelte", () => ({
  isRemote: false, remoteState: {}, onEvent: async (name: string, cb: typeof emit & typeof reconnect) => {
    if (name === "thread-event") emit = cb;
    if (name === "remote-reconnected") reconnect = cb;
    return () => {};
  },
  api: {
    projectsList: async () => [], workersList: async () => [], decisionsOpen: async () => [],
    settingsGet: vi.fn(), settingsSet: vi.fn(), threadGet: vi.fn(), threadAnswer: vi.fn(), threadAllowSite: vi.fn(),
    threadSend: vi.fn(), threadInstructions: vi.fn(),
    selftestMode: async () => null, backupStatus: async () => null,
    updateStatus: async () => null, artifactsList: async () => [],
    projectChatSend: vi.fn(), projectDelivery: async () => ({ enabled: true, paused: null, deliverables: [] }), projectGroupChats: vi.fn(async () => []), projectChat: vi.fn(),
  },
}));

function history(id: string, label = id): ProjectChat {
  const items = Array.from({ length: 1000 }, (_, i) =>
    ({ id: String(i), thread_id: "seat-" + id, kind: "note", text: label + i } as Item));
  return {
    coordinator: { id: "seat-" + id, project_id: id } as Thread, reviewer: null, coordinator_running: false, reviewer_running: false, decisions: [],
    has_older: true, revision: label, unchanged: false, items: items.slice(-PAGE),
  };
}

it("switches the shell before history arrives and ignores superseded responses", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  app.view = { kind: "project_new" };
  projects.list = Array.from({ length: 200 }, (_, i) => ({
    id: String(i), name: "Project " + i, coordinator_account_id: "mock",
  })) as Project[];
  projects.workers = Array.from({ length: 800 }, (_, i) => ({
    thread: { id: String(i), project_id: String(i % 200), updated_at: i * 137 % 800, status: "working", title: "Worker " + i },
  })) as WorkerRow[];
  const requests: ((c: ProjectChat) => void)[] = [];
  vi.mocked(api.projectChat).mockImplementation(() => new Promise(resolve => requests.push(resolve)));
  const shell = mount(App, { target: document.body });
  flushSync();
  const buttons = document.querySelectorAll<HTMLButtonElement>(".sidebar .switcher button.project");
  const button = (id: string) => Array.from(buttons).find(b => b.querySelector(".t")?.textContent === "Project " + id)!;
  const a = button("199"), b = button("198");
  const times: number[] = [];
  function click(el: HTMLButtonElement) {
    const start = performance.now();
    el.click();
    flushSync();
    times.push(performance.now() - start);
    expect(el.classList.contains("active")).toBe(true);
    expect(document.querySelector("main h1")?.textContent).toBe(el.querySelector(".t")?.textContent);
    expect(document.querySelector<HTMLTextAreaElement>("main textarea")?.disabled).toBe(false);
  }
  click(a);
  click(b);
  click(a);
  const groups = vi.mocked(api.projectGroupChats).mock.calls.length;
  requests[2](history("199"));
  await tick();
  await tick();
  expect(document.querySelectorAll("main .note")).toHaveLength(PAGE);
  expect(api.projectChat).toHaveBeenCalledWith("199", PAGE);
  click(b);
  expect(document.querySelector("main .note")).toBeNull();
  requests[3](history("198"));
  await tick();
  await tick();
  click(a);
  const warmStart = times.length;
  for (let i = 0; i < 10; i++) {
    emit({ kind: "delta", thread_id: "799", text: "working " });
    click(b);
    expect(document.querySelector("main .note")?.textContent).toBe("198960");
    emit({ kind: "delta", thread_id: "799", text: "progress " });
    click(a);
    expect(document.querySelector("main .note")?.textContent).toBe("199960");
  }
  // DOM flush proxy only. Deliberately avoid wall-time assertions on shared CI.
  const warm = times.slice(warmStart).sort((x, y) => x - y);
  expect(api.projectChat).toHaveBeenLastCalledWith("199", PAGE, "199");
  console.info("click to shell ms, cold ABA", times.slice(0, 3), "warm upper median", warm[10], "group calls", groups);
  requests.at(-1)!(history("199", "latest"));
  await tick();
  requests[1](history("198", "late"));
  requests[0](history("199", "old"));
  await tick();
  expect(document.querySelector("main .note")?.textContent).toBe("latest960");
  expect(groups).toBe(2);
  const composer = () => document.querySelector<HTMLTextAreaElement>('main textarea[aria-label="Message"]')!;
  function type(text: string) {
    composer().value = text;
    composer().dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
  }
  type("draft A");
  click(b);
  expect(composer().value).toBe("");
  type("draft B");
  click(a);
  expect(composer().value).toBe("draft A");
  // A message to the coordinator doesn't wait for the history.
  expect(document.querySelector<HTMLButtonElement>(".composer button.primary")?.disabled).toBe(false);
  requests.at(-1)!(history("199"));
  await tick();
  await tick();
  expect(document.querySelector<HTMLButtonElement>(".composer button.primary")?.disabled).toBe(false);
  type("");
  click(b);
  expect(composer().value).toBe("draft B");
  click(a);
  expect(composer().value).toBe("");
  await unmount(shell);
  projects.workers = [];
  projects.list = [];
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
}, 30000);

it("clears only the submitted draft across remounts, even when a new edit has identical text", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  projects.list = ["A", "B"].map(id => ({ id, name: id, coordinator_account_id: "mock" })) as Project[];
  vi.mocked(api.projectChat).mockImplementation(async id => ({ ...history(id), items: [], has_older: false }));
  async function visit(id: string) {
    app.view = { kind: "project", section: "chat", id };
    flushSync();
    await tick();
    await tick();
  }
  const shell = mount(App, { target: document.body });
  const field = () => document.querySelector<HTMLTextAreaElement>('main textarea[aria-label="Message"]')!;
  function edit(value: string) {
    field().value = value;
    field().dispatchEvent(new Event("input", { bubbles: true }));
    flushSync();
  }
  function submit() {
    let finish!: () => void;
    vi.mocked(api.projectChatSend).mockImplementationOnce(() => new Promise<void>(resolve => { finish = resolve; }));
    document.querySelector<HTMLButtonElement>(".composer button.primary")!.click();
    return async () => {
      finish();
      await tick();
      await tick();
    };
  }
  try {
    await visit("A");
    edit("send once");
    const sent = submit();
    await visit("B");
    edit("keep B");
    await sent();
    expect(field().value).toBe("keep B");
    await visit("A");
    expect(field().value).toBe("");
    edit("same");
    const old = submit();
    await visit("B");
    await visit("A");
    edit("changed");
    edit("same");
    await old();
    expect(field().value).toBe("same");
    const current = submit();
    await visit("B");
    await visit("A");
    await current();
    expect(field().value).toBe("");
    vi.mocked(api.projectChatSend).mockRejectedValueOnce(new Error("offline"));
    edit("retry");
    document.querySelector<HTMLButtonElement>(".composer button.primary")!.click();
    await visit("B");
    await tick();
    await visit("A");
    expect(field().value).toBe("retry");
  } finally {
    await unmount(shell);
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it("isolates worker drafts, delayed sends and instructions across direct A → B → A visits", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  vi.mocked(api.threadGet).mockImplementation(async id => ({
    thread: { id, title: id, project_id: "project", status: "working" } as Thread,
    items: [], decisions: [], revision: "", has_older: false, unchanged: false, running: true, dirty: null, git_error: null, delivery: null,
  }));
  const sends: (() => void)[] = [];
  const send = vi.mocked(api.threadSend).mockReset().mockImplementation(() =>
    new Promise<void>(resolve => sends.push(resolve)));
  const loads: ((text: string) => void)[] = [];
  const instructions = vi.mocked(api.threadInstructions).mockReset().mockImplementation(() =>
    new Promise(resolve => loads.push(text => resolve({ instructions: text, task: "", cloud: false }))));
  const route = (id: string) => ({ kind: "thread" as const, id, projectId: "project" });
  const field = () => document.querySelector<HTMLTextAreaElement>(".composer textarea")!;
  const edit = (text: string) => flushSync(() => {
    field().value = text;
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const submit = () => document.querySelector<HTMLButtonElement>(".composer button.primary")!.click();
  const show = () => document.querySelector<HTMLButtonElement>('button[title^="Everything this worker"]')!.click();
  const visit = async (id: string) => {
    app.view = route(id);
    await vi.waitFor(() => expect(document.querySelector("main h1")?.textContent).toBe(id));
    await tick();
  };
  app.view = route("draft-A");
  const shell = mount(App, { target: document.body });
  try {
    await visit("draft-A");
    edit("only A");
    show();
    await visit("draft-B");
    expect(field().value).toBe("");
    edit("only B");
    show();
    loads[1]("B instructions");
    await vi.waitFor(() => expect(document.querySelector(".instr")?.textContent).toContain("B instructions"));
    await visit("draft-A");
    expect(field().value).toBe("only A");
    expect(document.querySelector(".instr")).toBeNull();
    show();
    loads[2]("current A");
    await vi.waitFor(() => expect(document.querySelector(".instr")?.textContent).toContain("current A"));
    loads[0]("stale A");
    submit();
    await tick();
    expect(document.querySelector(".instr")?.textContent).toContain("current A");
    await visit("draft-B");
    expect(field().value).toBe("only B");
    submit();
    await visit("draft-A");
    submit();
    expect(send.mock.calls).toEqual([["draft-A", "only A", [], undefined, expect.any(String)], ["draft-B", "only B", [], undefined, expect.any(String)]]);
    edit("new draft");
    sends[1]();
    sends[0]();
    await tick();
    expect(field().value).toBe("new draft");
    await visit("draft-B");
    await vi.waitFor(() => expect(field().value).toBe(""));
    expect(instructions.mock.calls).toEqual([["draft-A"], ["draft-B"], ["draft-A"]]);
  } finally {
    await unmount(shell);
    vi.clearAllMocks();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  ["normal", "lost item", "late item", "short reconnect", "new message"].map(order => ({ role, order }))))(
  "repairs mounted $role replies once without navigation or history reads ($order)", async ({ role, order }) => {
    HTMLElement.prototype.scrollTo = vi.fn();
    vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
    vi.spyOn(app, "load").mockResolvedValue();
    await projects.init();
    vi.useFakeTimers();
    const worker = role === "worker";
    const id = role + order;
    const projectId = "reconnect-" + id;
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "coordinator", reviewer_account_id: "reviewer" } as Project];
    const thread = { id, project_id: projectId, account_id: role, kind: role, backend: "claude", title: id, status: "working" } as Thread;
    const answer = { id: "saved", thread_id: id, kind: "assistant", text: "persisted reply", label: "Test" } as Item;
    const initial = { thread, decisions: [], has_older: false, revision: "", unchanged: false, items: [], running: true, dirty: null, git_error: null, delivery: null };
    let release!: () => void;
    const pending = new Promise<void>(resolve => { release = resolve; });
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit, message) => {
      if (limit !== 0) return initial;
      await pending;
      return { ...initial, thread: { ...thread, status: "idle" }, items: message === answer.id ? [answer] : [] };
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockResolvedValue({
      coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
      coordinator_running: true, reviewer_running: true, items: [], decisions: [], has_older: false, revision: "", unchanged: false,
    });
    app.view = worker ? { kind: "thread", id, projectId } : { kind: "project", section: "chat", id: projectId };
    const shell = mount(App, { target: document.body });
    try {
      flushSync();
      await vi.advanceTimersByTimeAsync(0);
      emit({ kind: "delta", thread_id: id, turn_id: "turn", message_id: answer.id, text: "partial" });
      if (worker) emit({ kind: "pr", thread_id: id, url: "https://example.invalid/pull/1" });
      await tick();
      expect(document.querySelector(".assistant.live .md")?.textContent).toContain("partial");
      const complete = () => emit({ kind: "item", thread_id: id, item: answer });
      if (order === "normal") complete();
      if (order === "short reconnect" || order === "new message") reconnect();
      else emit({ kind: "status", thread_id: id, turn_id: "turn", status: "idle" });
      if (order === "late item") complete();
      if (order === "new message")
        emit({ kind: "delta", thread_id: id, turn_id: "turn", message_id: "next", text: "newer" });
      release();
      await vi.advanceTimersByTimeAsync(750);
      expect(document.querySelectorAll('[data-item="saved"]')).toHaveLength(1);
      expect(document.querySelector('[data-item="saved"]')?.textContent).toContain("persisted reply");
      expect(document.querySelector(".assistant.live .md")?.textContent?.trim() ?? "").toBe(order === "new message" ? "newer" : "");
      const reads: unknown[][] = worker ? [[id, PAGE], [id, 0]] : [];
      if (worker) reads.push([id, 0]);
      if (order !== "normal") reads.push([id, 0, "saved"]);
      else if (worker) reads.push([id, 0]);
      expect(get.mock.calls).toEqual(reads);
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId, PAGE]]);
    } finally {
      release();
      await unmount(shell);
      await vi.advanceTimersByTimeAsync(500);
      vi.useRealTimers();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  },
);

const page = { decisions: [], has_older: false, revision: "", unchanged: false, git_error: null };

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  ["match", "already saved", "next before lookup", "next during lookup", "terminal then next",
    "leave before lookup", "leave during lookup", "two gaps", "late failure", "batch", "cancel batch",
    "in-flight missing B", "in-flight returned B", "in-flight cancel", "in-flight burst",
    "in-flight no reconnect"].map(order => ({ role, order }))))(
  "binds delayed $role recovery to the visit and requested message ($order)", async ({ role, order }) => {
    HTMLElement.prototype.scrollTo = vi.fn();
    vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
    vi.spyOn(app, "load").mockResolvedValue();
    await projects.init();
    vi.useFakeTimers();
    const worker = role === "worker";
    const id = role + order;
    const projectId = "opening-" + id;
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "coordinator", reviewer_account_id: "reviewer" } as Project];
    const thread = { id, project_id: projectId, account_id: role, kind: role, backend: "claude", title: id, status: "working" } as Thread;
    const item = { id: "A", thread_id: id, kind: "assistant", text: "answer A", label: "Assistant" } as Item;
    const items = order === "already saved" ? [item] : [];
    let open!: () => void, finish!: () => void;
    const opening = new Promise<void>(resolve => { open = resolve; });
    const recovery = new Promise<void>(resolve => { finish = resolve; });
    const count = order.includes("batch") ? 33 : order === "two gaps" ? 2 : 1;
    const overlapping = order.startsWith("in-flight");
    const keys = overlapping ? ["A", "B"] : Array.from({ length: count }, (_, i) => i === 0 ? "A" : "reply-" + i);
    const stillWorking = order === "in-flight burst" || order === "in-flight no reconnect";
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit, requested) => {
      if (limit === 0) {
        await recovery;
        const ids = Array.isArray(requested) ? requested : requested ? [requested] : [];
        if (overlapping && Array.isArray(requested) && order !== "in-flight returned B")
          return { ...page, thread, items: [item], running: true, dirty: null, delivery: null };
        if (order === "in-flight burst" && requested === "B") {
          for (let i = 0; i < 10; i++) reconnect();
          return { ...page, thread, items: [], running: true, dirty: null, delivery: null };
        }
        const answers = ids.map(key => ({ ...item, id: key, created_at: keys.indexOf(key) }));
        return { ...page, thread: { ...thread, status: "idle" }, items: answers, running: false, dirty: null, delivery: null };
      }
      await opening;
      return { ...page, thread, items, running: true, dirty: null, delivery: null };
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockImplementation(async () => {
      await opening;
      return { ...page, coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
        coordinator_running: true, reviewer_running: true, items, decisions: [] };
    });
    app.view = worker ? { kind: "thread", id, projectId } : { kind: "project", section: "chat", id: projectId };
    const shell = mount(App, { target: document.body });
    const next = () => emit({ kind: "delta", thread_id: id, turn_id: "next", message_id: "B", text: "reply B" });
    const leave = () => flushSync(() => { app.view = { kind: "project_new" }; });
    try {
      flushSync();
      await vi.advanceTimersByTimeAsync(0);
      emit({ kind: "delta", thread_id: id, turn_id: "first", message_id: "A", text: "partial A" });
      if (order === "late failure") {
        emit({ kind: "status", thread_id: id, turn_id: "first", status: "idle" });
      } else if (order === "terminal then next") {
        emit({ kind: "status", thread_id: id, turn_id: "first", status: "idle" });
        emit({ kind: "status", thread_id: id, turn_id: "next", status: "working" });
        next();
      } else {
        reconnect();
        reconnect();
        for (const key of keys.slice(1)) {
          emit({ kind: "delta", thread_id: id, turn_id: key, message_id: key, text: "partial " + key });
          reconnect();
          reconnect();
        }
      }
      if (order === "next before lookup") next();
      if (order === "leave before lookup") leave();
      open();
      await vi.advanceTimersByTimeAsync(0);
      if (overlapping) {
        expect(get).toHaveBeenLastCalledWith(id, 0, ["A", "B"]);
        if (order !== "in-flight no reconnect") {
          for (let i = 0; i < 10; i++) reconnect();
        }
        if (order === "in-flight cancel") leave();
      }
      if (order === "next during lookup") next();
      if (order === "late failure") {
        next();
        emit({ kind: "item", thread_id: id, item: { ...item, id: "B", text: "B", created_at: 2 } });
        emit({ kind: "status", thread_id: id, turn_id: "next", status: "failed", error: "new failure" });
      }
      if (order === "leave during lookup" || order === "cancel batch") leave();
      finish();
      await vi.advanceTimersByTimeAsync(750);
      const reads: unknown[][] = worker ? [[id, PAGE], [id, 0]] : [];
      if (worker && order === "leave before lookup") reads.pop();
      if (order !== "already saved" && order !== "leave before lookup") {
        for (let index = 0; index < keys.length; index += 16) {
          const batch = keys.slice(index, index + 16);
          reads.push([id, 0, batch.length === 1 ? batch[0] : batch]);
          if (order === "cancel batch") break;
        }
      }
      if (worker && order === "late failure") reads.push([id, 0]);
      if (order === "in-flight missing B" || order === "in-flight burst") reads.push([id, 0, "B"]);
      expect(get.mock.calls).toEqual(reads);
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId, PAGE]]);
      const left = order.startsWith("leave") || order === "cancel batch" || order === "in-flight cancel";
      for (const key of keys) expect(document.querySelectorAll('[data-item="' + key + '"]'))
        .toHaveLength(left || (key === "B" && stillWorking) ? 0 : 1);
      if (order === "late failure") {
        expect([...document.querySelectorAll("[data-item]")].map(el => el.getAttribute("data-item"))).toEqual(["A", "B"]);
      }
      const newer = order.includes("next");
      expect(document.querySelector(".assistant.live .md")?.textContent?.trim() ?? "")
        .toBe(stillWorking ? "partial B" : newer ? "reply B" : "");
    } finally {
      open();
      finish();
      await unmount(shell);
      await vi.advanceTimersByTimeAsync(500);
      vi.useRealTimers();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  },
);

it.each(["worker", "coordinator", "reviewer"].flatMap(role =>
  ["terminal", "duplicate", "late item", "superseded", "navigation"].map(order => ({ role, order }))))(
  "recovers a $role completion during the last reconnect read ($order)", async ({ role, order }) => {
    HTMLElement.prototype.scrollTo = vi.fn();
    vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
    vi.spyOn(app, "load").mockResolvedValue();
    await projects.init();
    vi.useFakeTimers();
    const worker = role === "worker";
    const id = role + order;
    const projectId = "terminal-retry";
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "coordinator", reviewer_account_id: "reviewer" } as Project];
    const thread = { id, project_id: projectId, account_id: role, kind: role, backend: "claude", title: id, status: "working" } as Thread;
    const answer = { id: "B", thread_id: id, kind: "assistant", text: "saved B", label: "Assistant" } as Item;
    const snapshot = { ...page, thread, items: [], running: true, dirty: null, delivery: null };
    let release!: () => void;
    const retry = new Promise<void>(resolve => { release = resolve; });
    let reads = 0;
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit, requested) => {
      if (limit !== 0 || !requested) return snapshot;
      if (++reads === 1) reconnect();
      else if (reads === 2) await retry;
      else return { ...snapshot, thread: { ...thread, status: "idle" }, items: [answer] };
      return snapshot;
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockResolvedValue({ ...page,
      coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
      coordinator_running: true, reviewer_running: true, items: [], decisions: [],
    });
    app.view = worker ? { kind: "thread", id, projectId } : { kind: "project", section: "chat", id: projectId };
    const shell = mount(App, { target: document.body });
    try {
      flushSync();
      await vi.advanceTimersByTimeAsync(0);
      emit({ kind: "delta", thread_id: id, turn_id: "t", message_id: "B", text: "partial" });
      reconnect();
      await vi.advanceTimersByTimeAsync(0);
      expect(reads).toBe(2);
      const terminal = () => emit({ kind: "status", thread_id: id, turn_id: "t", status: "idle" });
      terminal();
      if (order === "duplicate") for (let i = 0; i < 10; i++) terminal();
      if (order === "late item") emit({ kind: "item", thread_id: id, item: answer });
      if (order === "superseded") emit({ kind: "delta", thread_id: id, turn_id: "next", message_id: "C", text: "new C" });
      if (order === "navigation") flushSync(() => { app.view = { kind: "project_new" }; });
      release();
      await vi.advanceTimersByTimeAsync(750);
      const expected = order === "late item" || order === "navigation" ? 2 : 3;
      expect(get.mock.calls).toEqual([...(worker ? [[id, PAGE], [id, 0]] : []), ...Array(expected).fill([id, 0, "B"])]);
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId, PAGE]]);
      expect(document.querySelectorAll('[data-item="B"]')).toHaveLength(order === "navigation" ? 0 : 1);
      expect(document.querySelector(".assistant.live .md")?.textContent?.trim() ?? "").toBe(order === "superseded" ? "new C" : "");
    } finally {
      release();
      await unmount(shell);
      await vi.advanceTimersByTimeAsync(500);
      vi.useRealTimers();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  },
);

it.each(["opening", "mounted", "superseded", "existing PR push"])(
  "refreshes only worker delivery after a PR event (%s)", async phase => {
    HTMLElement.prototype.scrollTo = vi.fn();
    vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
    vi.spyOn(app, "load").mockResolvedValue();
    await projects.init();
    vi.useFakeTimers();
    const id = "pr-" + phase;
    const thread = { id, project_id: "project", status: "working", title: id, branch: "topic" } as Thread;
    if (phase === "existing PR push") thread.pr_url = "https://example.invalid/current";
    const delivery = { commits: 2, uncommitted: false, unpushed: 2, pushed: false };
    const initial = { ...page, thread, items: [], running: true, dirty: false, delivery };
    const pushed = { ...delivery, unpushed: 0, pushed: true };
    let release!: () => void;
    const delayed = new Promise<void>(resolve => { release = resolve; });
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit) => {
      if (limit !== 0) {
        if (phase === "opening") await delayed;
        return initial;
      }
      if (phase === "superseded" && get.mock.calls.length === 3) {
        await delayed;
        return initial;
      }
      return { ...initial, thread: { ...thread, status: "failed", pr_url: null }, running: false, delivery: pushed };
    });
    app.view = { kind: "thread", id, projectId: "project" };
    const shell = mount(App, { target: document.body });
    try {
      flushSync();
      await vi.advanceTimersByTimeAsync(0);
      emit({ kind: "delta", thread_id: id, turn_id: "t", message_id: "active", text: "still working" });
      if (phase === "superseded") emit({ kind: "pr", thread_id: id, url: "https://example.invalid/old" });
      emit({ kind: "pr", thread_id: id, url: "https://example.invalid/current" });
      await vi.advanceTimersByTimeAsync(0);
      release();
      await vi.advanceTimersByTimeAsync(750);
      expect(get.mock.calls).toEqual([[id, PAGE], ...Array(phase === "opening" ? 1 : phase === "superseded" ? 3 : 2).fill([id, 0])]);
      expect(document.querySelector(".assistant.live .md")?.textContent).toContain("still working");
      expect(document.body.textContent).toContain("all on GitHub");
    } finally {
      release();
      await unmount(shell);
      await vi.advanceTimersByTimeAsync(500);
      vi.useRealTimers();
      vi.restoreAllMocks();
      vi.unstubAllGlobals();
    }
  },
);

it("keeps a pending WebFetch approval on its original request and generation after navigation", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  let release!: () => void;
  const blocked = new Promise<void>(resolve => { release = resolve; });
  const allow = vi.mocked(api.threadAllowSite).mockReturnValueOnce(blocked);
  vi.mocked(api.threadGet).mockImplementation(async id => ({
    thread: { id, title: id, project_id: "project", backend: "claude", status: "waiting_for_you", generation: 9 } as Thread,
    decisions: [], has_older: false, revision: "", unchanged: false,
    items: [{ id: "request-" + id, thread_id: id, kind: "approval", status: "open", label: "WebFetch",
      text: "example", data: { input: { url: "https://example.invalid/" } } } as Item],
    running: true, dirty: null, git_error: null, delivery: null,
  }));
  const answer = vi.mocked(api.threadAnswer).mockReset().mockResolvedValue(undefined);
  app.view = { kind: "thread", id: "A", projectId: "project" };
  const shell = mount(App, { target: document.body });
  try {
    await vi.waitFor(() => expect(document.querySelector(".approval.open button")).toBeTruthy());
    const original = (await vi.mocked(api.threadGet).mock.results[0].value).items[0];
    const button = Array.from(document.querySelectorAll<HTMLButtonElement>(".approval button"))
      .find(b => b.textContent.includes("Always allow"))!;
    button.click();
    expect(allow).toHaveBeenCalledExactlyOnceWith("A", "request-A", 9, "example.invalid");
    app.view = { kind: "thread", id: "B", projectId: "project" };
    await vi.waitFor(() => expect(document.querySelector("main h1")?.textContent).toBe("B"));
    original.id = "later-request";
    expect(answer).not.toHaveBeenCalled();
    release();
    await blocked;
    expect(allow).toHaveBeenCalledTimes(1);
    expect(api.settingsSet).not.toHaveBeenCalled();
    expect(answer).not.toHaveBeenCalled();
    expect(document.querySelector("main h1")?.textContent).toBe("B");
  } finally {
    release();
    await unmount(shell);
    await projects.openThread(null);
    vi.clearAllMocks();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
