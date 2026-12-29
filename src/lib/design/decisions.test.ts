import { expect, it } from "vitest";
import { sample } from "./sample";
import { about, awaiting, decisions, earlier, filter, history, isOutdated, pictureState, problemWith, replaceable, scopesFor, stands } from "./decisions";
import type { DecisionData, Entry, Media, Snapshot } from "./types";

const art = sample.media.find(m => m.id === "m-fang")!, shot = sample.media.find(m => m.id === "m-iron")!;
const empty: Snapshot = { ...sample, decisions: [], records: [], pages: [], quests: [], media: [art] };
const entry = (id: string, subject: string | null, data: Partial<DecisionData>, at = 1): Entry<"decision"> =>
  ({ id, kind: "decision", subject, revision: "r", by: "You", created_at: at, updated_at: at, data: { verdict: "approve", scope: "concept", reason: "Good.", ...data } });
const on = (m: Media) => ({ media: { id: m.id, sha256: m.sha256 } });
const all = (s: Snapshot, e: Entry[]) => history(decisions(s, e));

it("binds a decision to the exact picture and asks again when its bytes change", () => {
  const e = [entry("a", art.id, on(art))];
  expect(pictureState(all(empty, e), art).current.concept?.id).toBe("a");
  expect(awaiting(empty, e)).toEqual([]);

  const next = { ...art, sha256: "f".repeat(64) }, later = { ...empty, media: [next] };
  const s = pictureState(all(later, e), next);
  expect(s.latest).toBeUndefined();
  expect(s.current).toEqual({});
  expect(s.outdated.concept?.id).toBe("a");
  expect(awaiting(later, e)).toMatchObject([{ id: art.id, why: "changed", decision: { id: "a" } }]);

  // Judging another scope of the new version leaves the concept open. The old decision stays in the history.
  const design = [...e, entry("b", art.id, { ...on(next), scope: "design" }, 2)];
  expect(isOutdated(pictureState(all(later, design), next))).toBe(true);
  const both = [...design, entry("c", art.id, on(next), 3)];
  expect(awaiting(later, both)).toEqual([]);
  expect(all(later, both).list.map(d => d.id)).toEqual(["c", "b", "a"]);
});

it("keeps a decision when only the file's name changes", () => {
  const renamed = { ...art, id: "renamed" };
  expect(pictureState(all(empty, [entry("a", art.id, on(art))]), renamed).latest?.id).toBe("a");
});

it("follows chains of replacements and survives circles and gaps", () => {
  const h = all(empty, [entry("a", "x", {}), entry("b", "x", { supersedes: "a" }, 2), entry("c", "x", { supersedes: "b" }, 3), entry("lost", "x", { supersedes: "gone" }, 4)]);
  expect(earlier(h, h.byId.get("c")!).map(d => d.id)).toEqual(["b", "a"]);
  expect(h.list.filter(d => stands(h, d)).map(d => d.id)).toEqual(["lost", "c"]);
  expect(earlier(h, h.byId.get("lost")!)).toEqual([]);

  const file = (id: string, supersedes: string) => ({ id, supersedes, verdict: "approve" as const, scope: "design" as const, reason: "" });
  const loop = all({ ...empty, decisions: [file("p", "q"), file("q", "p"), file("self", "self"), file("into", "p")] }, []);
  expect([...loop.circular].sort()).toEqual(["p", "q", "self"]);
  expect(loop.list.filter(d => stands(loop, d)).map(d => d.id)).toEqual(["q", "self", "into"]);
  expect(earlier(loop, loop.byId.get("into")!).map(d => d.id)).toEqual(["p", "q"]);
});

it("keeps the scopes apart", () => {
  expect(scopesFor(art)).not.toContain("in-game");
  expect(scopesFor(shot)).not.toContain("concept");
  const h = all(sample, [entry("a", "knife", {}), entry("g", shot.id, { ...on(shot), scope: "in-game", verdict: "reject" })]);
  const make = (d: Partial<DecisionData>): DecisionData => ({ verdict: "approve", scope: "concept", reason: "Good.", ...d });
  expect(problemWith(make({ ...on(art), scope: "in-game" }), art.id, h, art)).toMatch(/concept picture/);
  expect(problemWith(make({ scope: "in-game" }), "knife", h)).toMatch(/from the game/);
  expect(problemWith(make({ ...on(shot), scope: "design", supersedes: "g" }), shot.id, h, shot)).toMatch(/can't be replaced/);
  expect(problemWith(make({ supersedes: "a" }), "spear", h)).toMatch(/same thing/);
  expect(problemWith(make({ supersedes: "a" }), "knife", h)).toBeNull();
  expect(problemWith(make({ reason: "  " }), "knife", h)).toMatch(/reason/);
  expect(problemWith(make({ media: { id: art.id, sha256: "0" } }), art.id, h, art)).toMatch(/changed/);
  expect(replaceable(h, "knife", "concept").map(d => d.id)).toEqual(["a"]);
  // A verdict on the knife's picture is no verdict on the knife.
  expect(about(all(sample, []), "knife")).toEqual([]);
});

it("refuses to replace a decision twice", () => {
  const h = all(empty, [entry("a", "x", {}), entry("b", "x", { supersedes: "a" }, 2)]);
  expect(problemWith({ verdict: "reject", scope: "concept", reason: "No.", supersedes: "a" }, "x", h)).toMatch(/already been replaced/);
});

it("lists what waits, most pressing first, and never treats silence as approval", () => {
  const stage: Entry<"stage"> = { id: "s", kind: "stage", subject: "trial", revision: "r", by: "You", created_at: 5, updated_at: 5, data: { stage: "Playtest", review: true } };
  const list = awaiting(sample, [stage]);
  expect(list[0]).toMatchObject({ id: "m-knife-a", why: "changed" });
  expect(list[1]).toMatchObject({ id: "trial", why: "review" });
  expect(list.map(a => a.id)).toContain("craft");
  expect(list.map(a => a.id)).toContain("m-knife-b");
  expect(list.map(a => a.id)).not.toContain("coat");
  expect(awaiting(sample, [stage, entry("d", "trial", { scope: "design" }, 6)]).map(a => a.id)).not.toContain("trial");
  expect(awaiting(sample, [entry("d", "craft", { scope: "design", verdict: "defer" })]).find(a => a.id === "craft")?.why).toBe("deferred");
  expect(awaiting(null, [])).toEqual([]);
});

it("marks where a decision came from and filters by verdict, scope, item and words", () => {
  const h = all(sample, [entry("a", "spear", { reason: "Heavy tip, short shaft" })]);
  expect(h.byId.get("d1")).toMatchObject({ origin: "files", subject: "m-knife-a" });
  expect(h.byId.get("d1")!.at).toBeUndefined();
  const title = (id: string) => sample.records.find(r => r.id === id)?.title ?? id;
  const ids = (f: Parameters<typeof filter>[1]) => filter(h, f, title).map(d => d.id);
  expect(ids({})).toEqual(["a", "d1"]);
  expect(ids({ verdict: "revise" })).toEqual(["d1"]);
  expect(ids({ scope: "design" })).toEqual([]);
  expect(ids({ item: "knife" })).toEqual(["d1"]);
  expect(ids({ text: "tusk SHORT" })).toEqual(["a"]);
});

it("keeps the ID of a decision from the files when others are added before it", () => {
  const d = (reason: string): DecisionData => ({ verdict: "approve", scope: "design", reason, record: "r1" });
  const first = decisions({ ...empty, decisions: [d("Old")] }, [])[0];
  const later = all({ ...empty, decisions: [{ ...d("New"), revision: "v2" }, { ...d("Old"), revision: "v2" }] }, [entry("mine", "r1", { scope: "design", supersedes: first.id })]);
  expect(later.list.filter(x => !stands(later, x)).map(x => x.reason)).toEqual(["Old"]);
  expect(later.list).toHaveLength(3);
});
