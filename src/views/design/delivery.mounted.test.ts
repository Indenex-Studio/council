// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi, type MockInstance } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import { api, type Project } from "../../lib/api.svelte";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";
import type { Entry, Evidence, Snapshot, StageData } from "../../lib/design/types";
import Delivery from "./Delivery.svelte";

const target = document.createElement("main");
const base = "https://github.com/example/sample-game/";
const project = (id: string) => ({ id, name: "Sample", github_repo: "example/sample-game" }) as Project;
const stage = (subject: string, data: StageData, more: Partial<Entry<"stage">> = {}): Entry<"stage"> => ({ id: "e-" + subject, kind: "stage", subject, revision: sample.revision, data, by: "You", created_at: Date.now(), updated_at: Date.now(), ...more });
const merged: Evidence = { url: base + "pull/12", kind: "pull", access: "ok", title: "Open the gate", state: "merged", number: 12, head: "2".repeat(40), mergeCommit: "3".repeat(40), checks: "passed", release: null, checkedAt: Date.now() };
const text = () => target.textContent!.replace(/\s+/g, " ");
const button = (words: string) => [...target.querySelectorAll("button")].find(b => b.textContent!.includes(words))!;
const settle = async () => { for (let i = 0; i < 3; i++) await new Promise(done => setTimeout(done, 0)); flushSync(); };
let mounted: ReturnType<typeof mount>, studio: Studio, count = 0;
let evidence: MockInstance<typeof api.designEvidence>, save: MockInstance<typeof api.designEntrySave>;

async function start(entries: Entry[], snapshot: Snapshot = sample, place?: string) {
  const p = project("p" + count++);
  studio = new Studio(p.id);
  studio.snapshot = snapshot;
  studio.state = { enabled: true, current: snapshot.revision, revisions: [], entries };
  studio.place = { tab: "delivery", subject: place };
  mounted = mount(Delivery, { target, props: { studio, project: p } });
  flushSync();
}
beforeEach(() => {
  localStorage.clear();
  document.body.append(target);
  evidence = vi.spyOn(api, "designEvidence").mockImplementation(async (_, urls) => urls.map(url => url === merged.url ? merged : { url, kind: "issue", access: "offline", message: "GitHub can't be reached.", checkedAt: Date.now() }));
  save = vi.spyOn(api, "designEntrySave").mockImplementation(async (_, e) => ({ ...e, id: e.id ?? "new", by: "You", created_at: 1, updated_at: Date.now() }) as never);
});
afterEach(async () => { await unmount(mounted); target.remove(); vi.restoreAllMocks(); });

it("shows the stages before GitHub answers, then where the two disagree", async () => {
  let answer = (_: Evidence[]) => {};
  evidence.mockImplementation(() => new Promise(done => (answer = done)));
  await start([stage("trial", { stage: "Released", review: true })]);
  expect(text()).toContain("The flooded orchard");
  expect(text()).toContain("Waiting for review");
  expect(text()).toContain("Asking GitHub");
  answer([merged]);
  await settle();
  expect(text()).toContain("You marked this Released, but no published build with the change was found.");
  expect(text()).toContain("Merged, not in a published build yet");
});

it("shows what couldn't be read as not known, and asks again only on Refresh", async () => {
  await start([]);
  await settle();
  expect(text()).toContain("Not known. GitHub can't be reached.");
  expect(text()).not.toMatch(/failed/i);
  expect(evidence).toHaveBeenCalledTimes(1);
  button("List").click();
  await settle();
  expect(evidence).toHaveBeenCalledTimes(1);
  button("Refresh").click();
  await settle();
  expect(evidence).toHaveBeenCalledTimes(2);
  expect(evidence.mock.calls[1][2]).toBe(true);
});

it("moves the stage, sets flags and adds a link to this project's repository", async () => {
  await start([stage("trial", { stage: "Development" })], sample, "trial");
  await settle();
  button("Playtest").click();
  await settle();
  expect(save).toHaveBeenLastCalledWith(studio.projectId, expect.objectContaining({ id: "e-trial", subject: "trial", data: { stage: "Playtest" } }));
  const [review, blocked] = target.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
  review.click();
  await settle();
  blocked.click();
  await settle();
  const why = target.querySelector<HTMLInputElement>("#blocked-why")!;
  why.value = "No art yet";
  why.dispatchEvent(new Event("input", { bubbles: true }));
  flushSync();
  button("Save the reason").click();
  await settle();
  const link = target.querySelector<HTMLInputElement>("#delivery-link")!;
  const put = (v: string) => { link.value = v; link.dispatchEvent(new Event("input", { bubbles: true })); flushSync(); button("Add").click(); };
  put("https://github.com/other/repo/pull/1");
  await settle();
  expect(text()).toContain("only this project's own repository");
  put(base + "issues/15");
  await settle();
  expect(save).toHaveBeenLastCalledWith(studio.projectId, expect.objectContaining({ data: { stage: "Playtest", review: true, blocked: "No art yet", links: [base + "issues/15"] } }));
  expect(evidence.mock.lastCall![1]).toEqual([base + "issues/15"]);
});

it("keeps an item that left the files and says why it needs a look", async () => {
  await start([stage("gone", { stage: "Design" })]);
  await settle();
  expect(text()).toContain("no longer in the open version");
});

it("says what is missing in a project without any of this, and stays short with thousands", async () => {
  await start([], { ...sample, records: [], pages: [], quests: [], media: [], delivery: [] });
  expect(text()).toContain("Nothing is on its way yet");
  expect(evidence).not.toHaveBeenCalled();
  await unmount(mounted);
  const records = Array.from({ length: 5000 }, (_, i) => ({ ...sample.records[0], id: "r" + i, title: "Design " + i }));
  await start([], { ...sample, records, delivery: records.map((r, i) => ({ record: r.id, url: `${base}issues/${i + 1}` })) });
  await settle();
  expect(target.querySelectorAll(".item").length).toBe(20);
  expect(evidence.mock.calls.every(c => c[1].length <= 50)).toBe(true);
});
