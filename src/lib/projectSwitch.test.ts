// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { app } from "./state.svelte";
import { projects } from "./projects.svelte";
import { api, type Item, type Project, type ProjectChat, type WorkerRow } from "./api.svelte";

vi.mock("./api.svelte", () => ({
  isRemote: false, remoteState: {}, onEvent: async () => () => {},
  api: {
    selftestMode: async () => null, backupStatus: async () => null,
    updateStatus: async () => null, artifactsList: async () => [],
    projectGroupChats: vi.fn(async () => []), projectChat: vi.fn(),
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
