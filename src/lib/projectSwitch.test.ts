// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import { api, type Settings, type Thread, type ThreadEvent, type Item, type Project, type ProjectChat, type WorkerRow } from "./api.svelte";

let emit: (event: ThreadEvent) => void;
let reconnect: () => void;

vi.mock("./api.svelte", () => ({
  isRemote: false, remoteState: {}, onEvent: async (name: string, callback: typeof emit & typeof reconnect) => {
    if (name === "thread-event") emit = callback;
    if (name === "remote-reconnected") reconnect = callback;
    return () => {};
  },
  api: {
    projectsList: async () => [], workersList: async () => [], decisionsOpen: async () => [],
    settingsGet: vi.fn(), settingsSet: vi.fn(), threadGet: vi.fn(), threadAnswer: vi.fn(),
    threadSend: vi.fn(), threadInstructions: vi.fn(),
    selftestMode: async () => null, backupStatus: async () => null,
    updateStatus: async () => null, artifactsList: async () => [],
    projectChatSend: vi.fn(), projectGroupChats: vi.fn(async () => []), projectChat: vi.fn(),
  },
}));

function history(id: string): ProjectChat {
  return {
    coordinator: null, reviewer: null, coordinator_running: false, reviewer_running: false, decisions: [],
    items: Array.from({ length: 1000 }, (_, i) => ({ id: String(i), kind: "note", text: id + i } as Item)),
  };
}

it("switches the shell before history arrives and ignores superseded responses", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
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
  const buttons = document.querySelectorAll<HTMLButtonElement>(".sidebar > button.item");
  const button = (id: string) => Array.from(buttons).find(b => b.textContent.endsWith("Project " + id))!;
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
  expect(document.querySelectorAll("main .note")).toHaveLength(1000);
  for (let i = 0; i < 10; i++) {
    click(b);
    expect(projects.chat).toBeNull();
    click(a);
  }
  // DOM flush proxy only. Deliberately avoid wall-time assertions on shared CI.
  const warm = times.slice(3).sort((x, y) => x - y);
  console.info("click to shell ms, cold ABA", times.slice(0, 3), "warm upper median", warm[10], "group calls", groups);
  requests.at(-1)!(history("latest"));
  await tick();
  requests[1](history("198"));
  requests[0](history("old"));
  await tick();
  expect(projects.chat?.items[0].text).toBe("latest0");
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
  expect(document.querySelector<HTMLButtonElement>(".composer button.primary")?.disabled).toBe(false);
  type("");
  click(b);
  expect(composer().value).toBe("draft B");
  click(a);
  expect(composer().value).toBe("");
  await unmount(shell);
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
}, 30000);

it("clears only the submitted draft across remounts, even when a new edit has identical text", async () => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  projects.list = ["A", "B"].map(id => ({ id, name: id, coordinator_account_id: "mock" })) as Project[];
  vi.mocked(api.projectChat).mockImplementation(() => new Promise(() => {}));
  function visit(id: string) {
    app.view = { kind: "project", section: "chat", id };
    flushSync();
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
    visit("A");
    edit("send once");
    const sent = submit();
    visit("B");
    edit("keep B");
    await sent();
    expect(field().value).toBe("keep B");
    visit("A");
    expect(field().value).toBe("");
    edit("same");
    const old = submit();
    visit("B");
    visit("A");
    edit("changed");
    edit("same");
    await old();
    expect(field().value).toBe("same");
    const current = submit();
    visit("B");
    visit("A");
    await current();
    expect(field().value).toBe("");
    vi.mocked(api.projectChatSend).mockRejectedValueOnce(new Error("offline"));
    edit("retry");
    document.querySelector<HTMLButtonElement>(".composer button.primary")!.click();
    visit("B");
    await tick();
    visit("A");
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
    thread: { id, title: id, status: "working" } as Thread,
    items: [], running: true, dirty: null, delivery: null,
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
    await vi.waitFor(() => expect(projects.view?.thread.id).toBe(id));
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
    expect(send.mock.calls).toEqual([["draft-A", "only A"], ["draft-B", "only B"]]);
    edit("new draft");
    sends[1]();
    sends[0]();
    await tick();
    expect(field().value).toBe("new draft");
    await visit("draft-B");
    expect(field().value).toBe("");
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
    const projectId = "reconnect";
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "mock" } as Project];
    const thread = { id, project_id: projectId, kind: role, backend: "claude", title: id, status: "working" } as Thread;
    const answer = { id: "saved", thread_id: id, kind: "assistant", text: "persisted reply", label: "Test" } as Item;
    const initial = { thread, items: [], running: true, dirty: null, delivery: null };
    let release!: () => void;
    const pending = new Promise<void>(resolve => { release = resolve; });
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit, message) => {
      if (limit !== 0) return initial;
      await pending;
      return { ...initial, thread: { ...thread, status: "idle" }, items: message === answer.id ? [answer] : [] };
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockResolvedValue({
      coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
      coordinator_running: true, reviewer_running: true, items: [], decisions: [],
    });
    app.view = worker ? { kind: "thread", id, projectId } : { kind: "project", section: "chat", id: projectId };
    const shell = mount(App, { target: document.body });
    try {
      flushSync();
      await vi.advanceTimersByTimeAsync(0);
      emit({ kind: "delta", thread_id: id, turn_id: "turn", message_id: answer.id, text: "partial" });
      if (worker) emit({ kind: "pr", thread_id: id, url: "https://example.invalid/pull/1" });
      await tick();
      expect(document.querySelector(".assistant.live")?.textContent).toContain("partial");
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
      expect(document.querySelector(".assistant.live")?.textContent?.trim() ?? "").toBe(order === "new message" ? "newer" : "");
      const reads: unknown[][] = worker ? [[id], [id, 0]] : [];
      if (order !== "normal") reads.push([id, 0, "saved"]);
      else if (worker) reads.push([id, 0]);
      expect(get.mock.calls).toEqual(reads);
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId]]);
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
    const projectId = "opening";
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "mock" } as Project];
    const thread = { id, project_id: projectId, kind: role, backend: "claude", title: id, status: "working" } as Thread;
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
          return { thread, items: [item], running: true, dirty: null, delivery: null };
        if (order === "in-flight burst" && requested === "B") {
          for (let i = 0; i < 10; i++) reconnect();
          return { thread, items: [], running: true, dirty: null, delivery: null };
        }
        const answers = ids.map(key => ({ ...item, id: key, created_at: keys.indexOf(key) }));
        return { thread: { ...thread, status: "idle" }, items: answers, running: false, dirty: null, delivery: null };
      }
      await opening;
      return { thread, items, running: true, dirty: null, delivery: null };
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockImplementation(async () => {
      await opening;
      return { coordinator: role === "coordinator" ? thread : null, reviewer: role === "reviewer" ? thread : null,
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
      const reads: unknown[][] = worker ? [[id]] : [];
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
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId]]);
      const left = order.startsWith("leave") || order === "cancel batch" || order === "in-flight cancel";
      for (const key of keys) expect(document.querySelectorAll('[data-item="' + key + '"]'))
        .toHaveLength(left || (key === "B" && stillWorking) ? 0 : 1);
      if (order === "late failure") {
        const seat = role === "coordinator" ? projects.chat?.coordinator : projects.chat?.reviewer;
        expect(worker ? projects.view?.thread : seat).toMatchObject({ status: "failed", error: "new failure" });
        expect((worker ? projects.view : projects.chat)?.items.map(i => i.id)).toEqual(["A", "B"]);
      }
      const newer = order.includes("next");
      expect(document.querySelector(".assistant.live")?.textContent?.trim() ?? "")
        .toBe(stillWorking ? "partial B" : newer ? "reply B" : "");
      if (newer) {
        const seat = role === "coordinator" ? projects.chat?.coordinator : projects.chat?.reviewer;
        expect((worker ? projects.view?.thread : seat)?.status).toBe("working");
        expect(worker ? projects.view?.running : role === "coordinator" ?
          projects.chat?.coordinator_running : projects.chat?.reviewer_running).toBe(true);
      }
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
    projects.list = [{ id: projectId, name: "Test", coordinator_account_id: "mock" } as Project];
    const thread = { id, project_id: projectId, kind: role, backend: "claude", title: id, status: "working" } as Thread;
    const answer = { id: "B", thread_id: id, kind: "assistant", text: "saved B", label: "Assistant" } as Item;
    const snapshot = { thread, items: [], running: true, dirty: null, delivery: null };
    let release!: () => void;
    const retry = new Promise<void>(resolve => { release = resolve; });
    let reads = 0;
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit) => {
      if (limit !== 0) return snapshot;
      if (++reads === 1) reconnect();
      else if (reads === 2) await retry;
      else return { ...snapshot, thread: { ...thread, status: "idle" }, items: [answer] };
      return snapshot;
    });
    const chat = vi.mocked(api.projectChat).mockReset().mockResolvedValue({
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
      expect(get.mock.calls).toEqual([...(worker ? [[id]] : []), ...Array(expected).fill([id, 0, "B"])]);
      expect(chat.mock.calls).toEqual(worker ? [] : [[projectId]]);
      expect(document.querySelectorAll('[data-item="B"]')).toHaveLength(order === "navigation" ? 0 : 1);
      expect(document.querySelector(".assistant.live")?.textContent?.trim() ?? "").toBe(order === "superseded" ? "new C" : "");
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
    const initial = { thread, items: [], running: true, dirty: false, delivery };
    const pushed = { ...delivery, unpushed: 0, pushed: true };
    let release!: () => void;
    const delayed = new Promise<void>(resolve => { release = resolve; });
    const get = vi.mocked(api.threadGet).mockReset().mockImplementation(async (_, limit) => {
      if (limit !== 0) {
        if (phase === "opening") await delayed;
        return initial;
      }
      if (phase === "superseded" && get.mock.calls.length === 2) {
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
      expect(get.mock.calls).toEqual(phase === "superseded" ? [[id], [id, 0], [id, 0]] : [[id], [id, 0]]);
      expect(projects.view).toMatchObject({
        thread: { status: "working", pr_url: "https://example.invalid/current" }, running: true, delivery: pushed,
      });
      expect(document.querySelector(".assistant.live")?.textContent).toContain("still working");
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

it.each(["read", "write"])("keeps a WebFetch approval on its original request during settings %s", async phase => {
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  let release!: () => void;
  const blocked = new Promise<void>(resolve => { release = resolve; });
  vi.mocked(api.settingsGet).mockImplementation(async () => {
    if (phase === "read") await blocked;
    return { allowed_sites: [] } as unknown as Settings;
  });
  vi.mocked(api.settingsSet).mockImplementation(async settings => {
    if (phase === "write") await blocked;
    return settings;
  });
  vi.mocked(api.threadGet).mockImplementation(async id => ({
    thread: { id, title: id, status: "waiting_for_you" } as Thread,
    items: [{ id: "request-" + id, thread_id: id, kind: "approval", status: "open", label: "WebFetch",
      text: "example", data: { input: { url: "https://example.invalid/" } } } as Item],
    running: true, dirty: null, delivery: null,
  }));
  const answer = vi.mocked(api.threadAnswer).mockReset().mockResolvedValue(undefined);
  app.view = { kind: "thread", id: "A", projectId: "project" };
  const shell = mount(App, { target: document.body });
  try {
    await vi.waitFor(() => expect(document.querySelector(".approval.open")).toBeTruthy());
    const original = projects.view!.items[0];
    const button = Array.from(document.querySelectorAll<HTMLButtonElement>(".approval button"))
      .find(b => b.textContent.includes("Always allow"))!;
    button.click();
    if (phase === "write") await vi.waitFor(() => expect(api.settingsSet).toHaveBeenCalled());
    app.view = { kind: "thread", id: "B", projectId: "project" };
    await vi.waitFor(() => expect(projects.view?.thread.id).toBe("B"));
    original.id = "later-request";
    expect(answer).not.toHaveBeenCalled();
    release();
    await vi.waitFor(() => expect(answer).toHaveBeenCalledExactlyOnceWith("A", "request-A", true));
    expect(projects.view?.thread.id).toBe("B");
  } finally {
    release();
    await unmount(shell);
    await projects.openThread(null);
    vi.clearAllMocks();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
