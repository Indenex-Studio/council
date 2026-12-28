// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Workspace from "./Workspace.svelte";
import { api, isRemote, remoteState, type Thread } from "../api.svelte";
import { projects } from "../projects.svelte";

vi.hoisted(() => { vi.stubEnv("DEV", false); });

it("maps the review links on Remote and says that dependencies are unknown", async () => {
  const row = (id: string, number: number, review_of: string | null) => ({ project_name: "Test", account_name: "Test", running: true, review_of, thread: {
    id, project_id: "p1", kind: "worker", number, title: "Task " + number, status: "working", cloud: false, backend: "claude" } as Thread });
  vi.spyOn(api, "workersList").mockResolvedValue([row("a", 1, null), row("b", 2, "a"), row("c", 3, null)]);
  const dashboard = vi.spyOn(api, "orchestrationDashboard");
  const root = document.createElement("main");
  const view = mount(Workspace, { target: root, props: { projectId: "p1", initial: "Map" } });
  try {
    await vi.waitFor(() => expect(root.querySelectorAll("li")).toHaveLength(2));
    flushSync();
    expect(root.textContent).toContain("Dependencies are unknown on Council Remote");
    expect(root.querySelector("li")!.textContent!.replace(/\s+/g, " ")).toMatch(/T2.*reviews.*T1/);
    expect(root.querySelectorAll("li")[1].textContent).toContain("Dependencies unknown");
    expect(root.textContent).not.toContain("Current status unknown");
    expect(dashboard).not.toHaveBeenCalled();
  } finally {
    await unmount(view);
    projects.workers = [];
    vi.restoreAllMocks();
  }
});

it("limits Remote to worker records, with no polling, and rechecks confirmation after reconnect", async () => {
  const records = [{ project_name: "Test", account_name: "Test", running: true, thread: {
    id: "task", project_id: "p1", kind: "worker", number: 1, title: "Export", status: "working",
    cloud: false, backend: "claude",
  } as Thread }];
  const workers = vi.spyOn(api, "workersList").mockResolvedValue(records);
  const dashboard = vi.spyOn(api, "orchestrationDashboard");
  const holds = vi.spyOn(api, "orchestrationHolds");
  const root = document.createElement("main");
  const view = mount(Workspace, { target: root, props: { projectId: "p1" } });
  try {
    expect(isRemote).toBe(true);
    await vi.waitFor(() => expect(root.textContent).toContain("Confirmed"));
    expect(root.textContent).not.toMatch(/Operations|Map|Restore|Review stale/);
    flushSync(() => { remoteState.offline = true; });
    expect(root.textContent).toContain("Disconnected");
    expect(root.textContent).not.toContain("Confirmed");
    expect(workers).toHaveBeenCalledTimes(1);
    flushSync(() => { remoteState.offline = false; });
    expect(root.textContent).not.toContain("Confirmed");
    await vi.waitFor(() => expect(root.textContent).toContain("Confirmed"));
    expect(workers).toHaveBeenCalledTimes(2);
    expect(dashboard).not.toHaveBeenCalled();
    expect(holds).not.toHaveBeenCalled();
  } finally {
    await unmount(view);
    remoteState.offline = false;
    projects.workers = [];
    vi.unstubAllEnvs();
    vi.restoreAllMocks();
  }
});
