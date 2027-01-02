// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { api, type ProjectChat, type ThreadView } from "./api.svelte";
import { forgetHistory, historyCache, PAGE } from "./historyCache";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";

// Keep the actual API wrappers and devmock revision comparison. A rendered
// preview alone cannot tell us whether validation fetched every row again.
it("reuses project and worker rows through zero-row validation without sharing drafts", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const scrollTo = HTMLElement.prototype.scrollTo;
  HTMLElement.prototype.scrollTo = vi.fn();
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  vi.spyOn(app, "load").mockResolvedValue();
  const projectRead = vi.spyOn(api, "projectChat");
  const workerRead = vi.spyOn(api, "threadGet");
  const lookup = vi.spyOn(historyCache, "get");
  const previous = { view: app.view, right: app.rightOpen, list: projects.list, workers: projects.workers };
  const field = () => document.querySelector<HTMLTextAreaElement>("main .composer textarea")!;
  const send = () => document.querySelector<HTMLButtonElement>("main .composer button.primary")!;
  const edit = (value: string) => flushSync(() => {
    field().value = value;
    field().dispatchEvent(new Event("input", { bubbles: true }));
  });
  const project = { kind: "project", id: "p1", section: "chat" } as const;
  const worker = { kind: "thread", id: "t1", projectId: "p1" } as const;
  const visit = (view: typeof project | typeof worker) => flushSync(() => { app.view = view; });
  let shell: ReturnType<typeof mount> | undefined;
  try {
    forgetHistory(null);
    [projects.list, projects.workers] = await Promise.all([api.projectsList(), api.workersList()]);
    app.rightOpen = false;
    app.view = project;
    shell = mount(App, { target: document.body });
    flushSync();
    const coldProject: ProjectChat = await projectRead.mock.results[0].value;
    await tick();
    expect(coldProject.items.length).toBeGreaterThan(0);
    edit("project draft");
    visit(worker);
    const coldWorker: ThreadView = await workerRead.mock.results[0].value;
    await tick();
    expect(coldWorker.items.length).toBeGreaterThan(0);
    expect(field().value).toBe("");
    edit("worker draft");

    for (const [view, cold, read, row, draft] of [
      [project, coldProject, projectRead, "c3", "project draft"],
      [worker, coldWorker, workerRead, "i2", "worker draft"],
    ] as const) {
      lookup.mockClear();
      visit(view);
      // Worker opening copies the array to merge in-flight events. Stable
      // item identity proves the returned page contains the original rows.
      const original = cold.items.find(i => i.id === row);
      expect(original).toBeDefined();
      expect(lookup.mock.results.some(r => r.value?.items.includes(original)), view.id).toBe(true);
      const preview = document.querySelector(`main [data-item="${row}"]`);
      expect(preview).toBeTruthy();
      expect(field().value).toBe(draft);
      // A message to the coordinator needs no verified history. One to a worker goes by its status.
      expect(send().disabled).toBe(view.kind === "thread");
      expect(document.querySelector("main .approval.open button")).toBeNull();
      expect(read.mock.calls.at(-1)).toEqual([view.id, PAGE, cold.revision]);
      edit(draft + " edited");
      const response = await read.mock.results.at(-1)!.value;
      await tick();
      expect(response).toMatchObject({ unchanged: true, revision: cold.revision, items: [] });
      expect(document.querySelector(`main [data-item="${row}"]`)).toBe(preview);
      expect(field().value).toBe(draft + " edited");
      expect(send().disabled).toBe(false);
      if (view.kind === "thread") expect(document.querySelector("main .approval.open button")).toBeTruthy();
    }
    visit(project);
    expect(field().value).toBe("project draft edited");
  } finally {
    if (shell) await unmount(shell);
    forgetHistory(null);
    app.view = previous.view;
    app.rightOpen = previous.right;
    projects.list = previous.list;
    projects.workers = previous.workers;
    HTMLElement.prototype.scrollTo = scrollTo;
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
