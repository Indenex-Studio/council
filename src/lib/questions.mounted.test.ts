// @vitest-environment jsdom
// What deletes or replaces something waits for the answer. In the desktop app window.confirm returns a
// Promise, which is always truthy, so here it does too.
import { afterEach, beforeEach, expect, it, vi, type MockInstance } from "vitest";
import { flushSync, mount, tick, unmount, type Component } from "svelte";
import { api, type BackupStatus, type Project, type ThreadView as Snapshot } from "./api.svelte";
import { app } from "./state.svelte";
import { chat } from "./chat.svelte";
import { projects } from "./projects.svelte";
import AccountSettings from "./AccountSettings.svelte";
import BackupSettings from "./BackupSettings.svelte";
import DeviceSettings from "./DeviceSettings.svelte";
import Ask from "../views/Ask.svelte";
import Files from "../views/Files.svelte";
import Knowledge from "../views/Knowledge.svelte";
import ProjectForm from "../views/ProjectForm.svelte";
import IndexView from "../views/IndexView.svelte";
import GalleryNotes from "../views/design/GalleryNotes.svelte";
import RemoteSettings from "./RemoteSettings.svelte";
import { Studio } from "./design/studio.svelte";
import Settings from "../views/Settings.svelte";
import Visuals from "../views/Visuals.svelte";
import WorkerTimeline from "../views/WorkerTimeline.svelte";

const sources = import.meta.glob<string>("/src/**/*.{ts,svelte}", { query: "?raw", import: "default", eager: true });
const root = document.createElement("main");
let view: ReturnType<typeof mount> | undefined;
let project: Project;
const settle = async () => { await new Promise(done => setTimeout(done, 0)); flushSync(); await tick(); };
const question = () => document.querySelector<HTMLDialogElement>("dialog.ask");
const button = (name: string, within: Element) => [...within.querySelectorAll("button")].find(b => b.textContent.trim() === name);
async function press(name: string, within: Element = root) {
  await vi.waitFor(() => { flushSync(); expect(button(name, within)?.disabled, name).toBe(false); });
  button(name, within)!.click();
  await settle();
}
const answer = (name: string) => press(name, question()!);
function show<P extends Record<string, unknown>>(component: Component<P>, props: P) {
  view = mount(component, { target: root, props });
}

beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {}, removeEventListener() {} }));
  vi.stubGlobal("confirm", vi.fn(async () => false));
  HTMLElement.prototype.scrollTo = HTMLElement.prototype.scrollIntoView = vi.fn();
  document.body.append(root);
  app.settings = await api.settingsGet();
  app.accounts = await api.accountsList();
  projects.list = await api.projectsList();
  project = projects.list[0];
});
afterEach(async () => {
  if (view) await unmount(view);
  view = undefined;
  root.remove();
  app.view = { kind: "ask" };
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const status = { repo: "me/backup", hours: 24, media: true, sync: false, device_name: "", device: "desk", running: false,
  state: { skipped: [], last_at: 1, files: 1, bytes: 1 } } as unknown as BackupStatus;

const places: [string, string, string, () => Promise<MockInstance>][] = [
  ["a project", "Delete project", "Delete project", async () => {
    vi.spyOn(api, "projectGet").mockResolvedValue(project);
    show(ProjectForm, { project });
    return vi.spyOn(api, "projectDelete").mockResolvedValue(null as never);
  }],
  ["a chat", "Delete", "Delete", async () => {
    const { chat_id } = await api.askSend(null, "Name the harbour", []);
    await chat.open(chat_id);
    vi.spyOn(chat, "loadRecent").mockResolvedValue();
    show(Ask, {});
    return vi.spyOn(api, "chatDelete").mockResolvedValue();
  }],
  ["everything, with a backup", "Restore this", "Restore", async () => {
    vi.spyOn(api, "backupStatus").mockResolvedValue(status);
    vi.spyOn(api, "backupList").mockResolvedValue([{ commit: "abcdef1234", at: 1 }] as never);
    show(BackupSettings, {});
    await press("Restore…");
    return vi.spyOn(api, "backupRestore").mockResolvedValue();
  }],
  ["a project file", "Delete", "Delete", async () => {
    vi.spyOn(api, "filesList").mockResolvedValue([{ name: "plan.md", size: 1, modified: 1 }] as never);
    show(Files, { project });
    return vi.spyOn(api, "fileDelete").mockResolvedValue();
  }],
  ["a picture", "Remove", "Remove", async () => {
    show(Visuals, { project });
    return vi.spyOn(api, "visualDelete").mockResolvedValue();
  }],
  ["a paired phone", "Remove", "Remove", async () => {
    vi.spyOn(api, "remoteStatus").mockResolvedValue({ enabled: true, port: 1, listening: true, error: null, serve_command: "", url: null, public_host: "",
      tailscale: { installed: true, running: true, state: "", dns_name: null, served: true }, cloudflared: { installed: false, running: false }, devices: [{ id: "d", name: "Pixel", last_seen: 1 }] } as never);
    show(RemoteSettings, {});
    return vi.spyOn(api, "remoteRevoke").mockResolvedValue();
  }],
  ["an Index topic", "×", "Remove", async () => {
    show(IndexView, { q: "" });
    return vi.spyOn(api, "indexDelete").mockResolvedValue();
  }],
  ["a note on a picture", "Remove", "Remove", async () => {
    const studio = new Studio("p1");
    studio.state = { ...studio.state, entries: [{ id: "n", kind: "note", subject: "m", revision: "", data: { text: "Too dark" }, by: "You", created_at: 1, updated_at: 1 }] as never };
    show(GalleryNotes, { studio, project: { id: "p", coordinator_account_id: "a" } as never, media: { id: "m", kind: "image" } as never, time: 0, onseek: () => {} });
    return vi.spyOn(studio, "remove").mockResolvedValue();
  }],
  ["an account", "Remove", "Remove", async () => {
    show(Settings, {});
    [...root.querySelectorAll<HTMLElement>(".tab")].find(b => b.textContent.includes("Accounts"))!.click();
    return vi.spyOn(api, "accountRemove").mockResolvedValue();
  }],
];
it.each(places)("deletes or replaces %s only after a yes", async (_, name, ok, open) => {
  const action = await open();
  await press(name);
  expect(question()).toBeTruthy();
  expect(action).not.toHaveBeenCalled();
  await answer("Cancel");
  expect(question()).toBeNull();
  expect(action).not.toHaveBeenCalled();
  await press(name);
  await answer(ok);
  expect(action).toHaveBeenCalledOnce();
  expect(confirm).not.toHaveBeenCalled();
});

it("deletes the Knowledge entry that the question named", async () => {
  const [entry] = await api.knowledgeList(project.id, null);
  const remove = vi.spyOn(api, "knowledgeDelete").mockResolvedValue();
  show(Knowledge, { project });
  await vi.waitFor(() => { flushSync(); expect(root.textContent).toContain(entry.title); });
  [...root.querySelectorAll("button")].find(b => b.textContent.includes(entry.title))!.click();
  await press("Delete");
  expect(question()!.textContent).toContain(entry.title);
  await answer("Cancel");
  expect(remove).not.toHaveBeenCalled();
  await press("Delete");
  await answer("Delete");
  expect(remove).toHaveBeenCalledExactlyOnceWith(entry.id);
});

it("gives the keyboard back after keeping the current sign-in", async () => {
  show(AccountSettings, {});
  await settle();
  const again = () => [...root.querySelectorAll("button")].find(b => /^Sign in( again)?$/.test(b.textContent.trim()))!;
  again().focus();
  again().click();
  await settle();
  const keep = button("Keep the current one", root)!;
  keep.focus();
  keep.click();
  await settle();
  expect(button("Keep the current one", root)).toBeUndefined();
  expect(document.activeElement).toBe(again());
});

it("takes a device off the list only after a yes", async () => {
  app.settings = { ...app.settings!, devices: [{ name: "laptop", host: "l", council: "", repos: {} }, { name: "tower", host: "t", council: "", repos: {} }] };
  show(DeviceSettings, {});
  await press("Remove");
  expect(question()!.textContent).toContain("Remove laptop?");
  await answer("Cancel");
  expect(root.textContent).toContain("laptop");
  await press("Remove");
  await answer("Remove");
  const left = [...root.querySelectorAll(".opt")].map(o => o.textContent.trim());
  expect(left).not.toContain("laptop");
  expect(left).toContain("tower");
});

it("removes a worker's folder and its uncommitted changes only when each is agreed to", async () => {
  await projects.loadWorkers();
  const id = "t1"; // the mock's worker with uncommitted changes
  app.view = { kind: "thread", id, projectId: project.id } as never;
  const snapshot: Snapshot = await api.threadGet(id);
  expect(snapshot.dirty).toBe(true);
  const remove = vi.spyOn(api, "threadRemove").mockResolvedValue();
  show(WorkerTimeline, { id });

  await press("Remove");
  await answer("Delete the folder");
  expect(question()!.textContent).toContain("uncommitted changes");
  await answer("Cancel");
  expect(question()).toBeNull();

  await press("Remove");
  await answer("Delete the folder");
  await answer("Delete the changes");
  expect(question()!.textContent).toContain("uncommitted changes in it are deleted");
  await answer("Cancel");
  expect(question()).toBeNull();
  expect(remove).not.toHaveBeenCalled();

  await press("Remove");
  await answer("Keep the folder");
  expect(question()!.textContent).toContain("folder is kept");
  expect(remove).not.toHaveBeenCalled();
  await answer("Remove");
  expect(remove).toHaveBeenCalledExactlyOnceWith(id, false, false);
});

it("uses ask() instead of window.confirm and alert everywhere", () => {
  const found = Object.entries(sources).filter(([name, text]) => {
    const code = text.replace(/^\s*(\/\/|\*|\/\*).*$/gm, "");
    return !/\.test\./.test(name) && !/\bconst confirm = /.test(code) && /(?<![.\w$])(?:(?:window|globalThis)\.)?(?:confirm|alert)\(/.test(code);
  }).map(([name]) => name);
  expect(found).toEqual([]);
});

it("sends more work to a finished cloud worker, but not to a finished local or read-only one", async () => {
  await projects.loadWorkers();
  const id = "t1";
  const snapshot: Snapshot = await api.threadGet(id);
  const get = vi.spyOn(api, "threadGet");
  const send = vi.spyOn(api, "threadSend").mockResolvedValue(undefined as never);
  const open = async (over: Partial<Snapshot["thread"]>) => {
    if (view) await unmount(view);
    get.mockResolvedValue({ ...snapshot, thread: { ...snapshot.thread, status: "done", session_id: "task", ...over } });
    show(WorkerTimeline, { id });
    await vi.waitFor(() => { flushSync(); expect(root.querySelector("textarea[aria-label=Message]")).not.toBeNull(); });
    const box = root.querySelector<HTMLTextAreaElement>("textarea[aria-label=Message]")!;
    box.value = "Fix the empty save";
    box.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    return box;
  };
  await open({ cloud: false });
  expect(button("Send", root)!.disabled).toBe(true);
  await open({ cloud: true, profile: "read_only" });
  expect(button("Send", root)!.disabled).toBe(true);
  const box = await open({ cloud: true, profile: "edit_in_worktree" });
  expect(box.placeholder).toContain("open this worker again");
  await press("Send");
  expect(send.mock.calls[0].slice(0, 2)).toEqual([id, "Fix the empty save"]);
});
