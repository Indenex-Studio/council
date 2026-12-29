import { describe, expect, it } from "vitest";
import { blank, change, chunks, facts, fingerprint, itemsOf, linkProblem, mismatches, readLink, since, staleness, subjectsOf, summary, type ItemLink } from "./delivery";
import { sample } from "./sample";
import type { Entry, Evidence, StageData } from "./types";

const repo = "https://github.com/example/sample-game/";
const link = (path: string): ItemLink => ({ url: repo + path, label: path, own: false });
const ev = (path: string, more: Partial<Evidence> = {}): Evidence => ({ url: repo + path, kind: readLink(repo + path)!.kind, access: "ok", title: "T", checkedAt: 0, ...more });
const known = (...list: Evidence[]) => new Map(list.map(e => [e.url, e]));
const entry = (subject: string, data: StageData, more: Partial<Entry<"stage">> = {}): Entry<"stage"> => ({ id: "e-" + subject, kind: "stage", subject, revision: sample.revision, data, by: "You", created_at: 0, updated_at: 0, ...more });
const texts = (stage: Parameters<typeof mismatches>[0], ...list: Evidence[]) => mismatches(stage, list.map(e => link(e.url.slice(repo.length))), known(...list)).map(m => m.text);
const release = { tag: "v0.4", url: repo + "releases/tag/v0.4", publishedAt: "2026-12-01T10:00:00Z" };
const merged = ev("pull/12", { state: "merged", mergeCommit: "3".repeat(40), head: "2".repeat(40), checks: "passed", release: null });

describe("links", () => {
  it("reads the four kinds and nothing else", () => {
    expect(readLink(repo + "pull/12/files")).toMatchObject({ kind: "pull", id: "12", label: "Pull request 12" });
    expect(readLink(repo + "issues/15#top")?.label).toBe("Issue 15");
    expect(readLink(repo + "commit/" + "a".repeat(40))?.label).toBe("Commit aaaaaaa");
    expect(readLink(repo + "releases/tag/game%2Fv1")?.id).toBe("game/v1");
    for (const bad of ["javascript:alert(1)", "http://github.com/a/b/pull/1", "https://github.com.evil.org/a/b/pull/1", repo, repo + "actions/runs/1"]) expect(readLink(bad)).toBeNull();
  });
  it("says why a link can't be added", () => {
    expect(linkProblem(repo + "pull/1", "Example/Sample-Game", [])).toBeNull();
    expect(linkProblem(repo + "pull/1", "other/repo", [])).toContain("other/repo");
    expect(linkProblem(repo + "pull/1", null, [repo + "pull/1"])).toContain("already");
    expect(linkProblem("hello", null, [])).toContain("Paste");
  });
});

describe("items", () => {
  it("joins stages and links, and keeps items that left the files", () => {
    const items = itemsOf(sample, [entry("craft", { stage: "Design", links: [repo + "pull/9", repo + "issues/15"] }), entry("gone", { stage: "Concept" }), entry("craft", { stage: "Playtest" }, { updated_at: -5 })]);
    const craft = items.find(i => i.id === "craft")!;
    expect(craft.stage).toBe("Design");
    expect(craft.links.map(l => [l.label, l.own])).toEqual([["Issue 15", false], ["Pull request 9", true]]);
    expect(items.find(i => i.id === "gone")).toMatchObject({ exists: false, title: "gone" });
    expect(items.find(i => i.id === "trial")).toMatchObject({ stage: null, exists: true });
  });
  it("calls an entry stale only for a stated reason", () => {
    const subjects = subjectsOf(sample), craft = subjects.get("craft")!;
    const item = (e: Entry<"stage">) => itemsOf(sample, [e]).find(i => i.id === e.subject)!;
    const old = item(entry("craft", { stage: "Design" }, { revision: "v1" }));
    const label = "version 1";
    expect(staleness(old, sample.revision, craft, { subject: { ...craft, title: "Older" }, label }, 0)).toMatchObject({ stale: true, why: expect.stringContaining("version 1") });
    expect(staleness(old, sample.revision, craft, { subject: { ...craft, source: { path: "x", revision: "v1" } } as typeof craft, label }, 0)).toBeNull();
    expect(staleness(old, sample.revision, craft, undefined, 0)).toMatchObject({ stale: false, why: expect.stringContaining("isn't known") });
    expect(staleness(item(entry("gone", { stage: "Design" })), sample.revision, undefined, undefined, 0)?.stale).toBe(true);
    expect(staleness(item(entry("craft", { stage: "Design" })), sample.revision, craft, undefined, 61 * 86_400_000)?.why).toContain("61 days");
    expect(staleness(item(entry("craft", { stage: "Released" })), sample.revision, craft, undefined, 61 * 86_400_000)).toBeNull();
    expect(fingerprint(undefined)).toBeNull();
  });
});

describe("GitHub next to the stage", () => {
  it("never takes a merge for a release", () => {
    expect(texts("Released", merged)).toEqual(["You marked this Released, but no published build with the change was found."]);
    expect(texts("Playtest", merged)).toEqual(["Merged, not in a published build yet."]);
    expect(texts("Design", merged)).toContain("Work on this has been merged, but you have it at Design.");
    expect(summary([link("pull/12")], known(merged)).value).toBe("Merged, not in a published build yet");
    expect(facts(merged).at(-1)).toEqual({ label: "Published build", value: "None found with this change", known: true });
  });
  it("agrees quietly when a published build has it", () => {
    const e = { ...merged, release };
    expect(texts("Released", e)).toEqual([]);
    expect(texts("Playtest", e)[0]).toContain("v0.4");
    expect(texts("Released", e, { ...merged, url: repo + "pull/13" })[0]).toContain("some of the linked changes");
    // A build linked by hand doesn't prove that a merged change is in it.
    expect(texts("Released", merged, ev("releases/tag/v0.4", { release }))[0]).toContain("no published build");
  });
  it("doesn't take a build linked next to a closed pull request for one that has it", () => {
    const closed = ev("pull/12", { state: "closed" }), build = ev("releases/tag/v0.4", { release });
    expect(summary([link("pull/12"), link("releases/tag/v0.4")], known(closed, build)).value).toBe("Pull request 12 was closed without merging");
    expect(texts("Released", closed, build)).toEqual(["You marked this Released, but pull request 12 was closed without merging."]);
    expect(texts("Playtest", closed, build)).toEqual(["Pull request 12 was closed without merging."]);
  });
  it("says when a build is a pre-release", () => {
    const e = { ...merged, release: { ...release, prerelease: true } };
    expect(summary([link("pull/12")], known(e)).value).toBe("In pre-release v0.4");
    expect(facts(e).at(-1)!.value).toContain("(pre-release)");
  });
  it("shows missing access as not known, never as failed or not done", () => {
    for (const access of ["denied", "missing", "offline", "limited"] as const) {
      const e = ev("pull/12", { access, title: undefined });
      expect(blank(e)).toBe(true);
      expect(facts(e)).toEqual([]);
      expect(summary([link("pull/12")], known(e))).toMatchObject({ known: false, value: expect.stringContaining("Not known") });
      expect(mismatches("Released", [link("pull/12")], known(e))).toEqual([{ sure: false, text: expect.stringContaining("isn't known") }]);
      expect(texts("Playtest", e)).toEqual([]);
    }
    const unread = { ...merged, release: undefined };
    expect(mismatches("Released", [link("pull/12")], known(unread))[0].sure).toBe(false);
    expect(facts(unread).at(-1)).toMatchObject({ value: "Not known", known: false });
    expect(summary([link("pull/12")], known(unread)).known).toBe(false);
    // Not asked yet.
    expect(mismatches("Released", [link("pull/12")], new Map())[0].sure).toBe(false);
  });
  it("doesn't hold an old answer against anyone", () => {
    const old = { ...merged, access: "offline" as const, message: "GitHub can't be reached. This is what GitHub said 3 hours ago." };
    expect(mismatches("Released", [link("pull/12")], known(old))).toEqual([{ sure: false, text: expect.stringContaining("isn't known") }]);
    expect(texts("Released", { ...old, release })).toEqual([]);
    expect(summary([link("pull/12")], known(old)).value).toContain("an earlier answer");
  });
  it("covers open work, closed work and issues", () => {
    expect(texts("Released", ev("pull/12", { state: "open" }))).toEqual(["You marked this Released, but pull request 12 is still open."]);
    expect(texts("Development", ev("pull/12", { state: "closed" }))).toEqual(["Pull request 12 was closed without merging."]);
    expect(texts("Design", ev("issues/15", { state: "closed" }))).toEqual(["Issue 15 is closed, but you have this at Design."]);
    expect(texts("Released", ev("issues/15", { state: "open" }))).toContain("Issue 15 is still open.");
    expect(texts("Development", ev("pull/12", { state: "open" }))).toEqual([]);
    expect(texts("Released")).toEqual(["You marked this Released, but no change or build is linked that would show it."]);
    expect(texts(null, merged)).toEqual(["Merged, not in a published build yet."]);
  });
});

it("keeps entries small and times readable", () => {
  expect(change({ stage: "Design", review: true, blocked: "Art" }, { review: false, blocked: " " })).toEqual({ stage: "Design" });
  expect(change(undefined, { stage: "Playtest", links: [] })).toEqual({ stage: "Playtest" });
  expect([since(0, 30_000), since(0, 60_000), since(0, 7_200_000), since(0, 3 * 86_400_000)]).toEqual(["just now", "1 minute ago", "2 hours ago", "3 days ago"]);
  expect(chunks([1, 2, 3], 2)).toEqual([[1, 2], [3]]);
});
