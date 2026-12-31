// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { api, type ProjectDelivery } from "../api.svelte";
import { app } from "../state.svelte";
import { mockDeliverable } from "../deliveryMock";
import Deliverables from "./Deliverables.svelte";

const root = document.createElement("main");
let view: ReturnType<typeof mount> | null = null;
let data: ProjectDelivery;
const text = () => root.textContent!.replace(/\s+/g, " ");
const button = (name: string) => [...root.querySelectorAll("button")].find(b => b.textContent!.replace(/\s+/g, " ").trim().startsWith(name))!;
async function settle() {
  await vi.advanceTimersByTimeAsync(0);
  flushSync();
}
async function press(name: string) {
  flushSync(() => button(name).click());
  await settle();
}
async function start() {
  view = mount(Deliverables, { target: root, props: { projectId: "p1", active: true } });
  flushSync();
  await settle();
}

beforeEach(() => {
  vi.useFakeTimers();
  document.body.append(root);
  data = { enabled: true, paused: null, deliverables: [mockDeliverable()] };
  vi.spyOn(api, "projectDelivery").mockImplementation(async () => data);
});
afterEach(async () => {
  if (view) await unmount(view);
  view = null;
  root.replaceChildren();
  root.remove();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

it("shows the owner, the stage and who acts next, and the rest on request", async () => {
  await start();
  expect(text()).toContain("T5");
  expect(root.querySelector(".stage")!.textContent).toBe("Tested");
  expect(text()).toContain("Owner: Finish and hand in");
  expect(text()).not.toContain("claude/save-slots");
  await press("T5");
  expect(text()).toContain("claude/save-slots at aaaaaaaa");
  expect(text()).toContain("cargo test save passed at aaaaaaaa");
  expect(text()).toContain("To ready for a pull request: not reached");
  flushSync(() => root.querySelector<HTMLButtonElement>("dd .link")!.click());
  expect(app.view).toEqual({ kind: "thread", id: "w5", projectId: "p1" });
});

it("keeps every step apart from the next one", async () => {
  const sha = "a".repeat(40);
  data.deliverables = [
    mockDeliverable({ id: "1", execution: "queued", evidence: [] }),
    mockDeliverable({ id: "2", execution: "sent", evidence: [] }),
    mockDeliverable({ id: "3", execution: "running", evidence: [] }),
    // An older commit's test says nothing about what is there now.
    mockDeliverable({ id: "4", evidence: [{ ...mockDeliverable().evidence[0], current: false }] }),
    mockDeliverable({ id: "5", ready_sha: sha, review: "waiting for a reviewer" }),
    mockDeliverable({ id: "6", ready_sha: sha, review: "changes requested" }),
    mockDeliverable({ id: "7", ready_sha: sha, review: "passed", assignment: "accepted", publication: "ready for a pull request" }),
    mockDeliverable({ id: "8", ready_sha: sha, review: "failed", pr_url: "https://github.com/o/r/pull/1" }),
  ];
  await start();
  expect([...root.querySelectorAll(".stage")].map(s => s.textContent)).toEqual(
    ["Queued", "Requested", "Running", "Running", "Waiting for review", "Changes requested", "Ready for pull request", "Changes requested"]);
});

it("shows blockers without opening anything", async () => {
  data.deliverables = [mockDeliverable({ blockers: ["Waiting for a reviewer: only claude may review this project"] })];
  await start();
  expect(root.querySelector(".blocker")!.textContent).toContain("only claude may review");
});

it("pauses after a confirmation and tells stopped monitoring from a confirmed stop", async () => {
  const pause = vi.spyOn(api, "projectPause").mockImplementation(async () => {
    data = { ...data, paused: {
      since: 0, reason: null, reminders_cancelled: 2,
      stopped: [{ id: "a", number: 1, title: "A", confirmed: true }, { id: "b", number: 2, title: "B", confirmed: false }],
      remote: [{ id: "c", number: 3, title: "C", execution: "disconnected" }],
    }, deliverables: [mockDeliverable({ execution: "disconnected", evidence: [] })] };
  });
  const resume = vi.spyOn(api, "projectResume").mockImplementation(async () => { data = { ...data, paused: null }; });
  await start();
  await press("Pause project");
  expect(pause).not.toHaveBeenCalled();
  await press("Pause");
  expect(pause).toHaveBeenCalledWith("p1", null);
  expect(text()).toContain("Stopped, confirmed: T1");
  expect(text()).toContain("not confirmed yet: T2");
  expect(text()).toContain("May still be running in the cloud, where Council can't stop them: T3");
  expect(text()).toContain("Cancelled reminders: 2");
  expect(root.querySelector(".stage")!.textContent).toBe("Monitoring stopped");
  // Nothing resumes by itself.
  await vi.advanceTimersByTimeAsync(60_000);
  expect(resume).not.toHaveBeenCalled();
  await press("Resume project");
  expect(resume).toHaveBeenCalledWith("p1");
  expect(text()).not.toContain("This project is paused");
});

it("reads nothing while it isn't active, and says when a read failed", async () => {
  view = mount(Deliverables, { target: root, props: { projectId: "p1", active: false } });
  flushSync();
  await vi.advanceTimersByTimeAsync(20_000);
  expect(api.projectDelivery).not.toHaveBeenCalled();
  await unmount(view);
  vi.mocked(api.projectDelivery).mockRejectedValue("no answer");
  await start();
  expect(root.querySelector("[role=alert]")!.textContent).toContain("no answer");
});
