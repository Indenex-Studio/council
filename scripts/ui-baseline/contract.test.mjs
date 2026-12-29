// Runs with the front-end tests. Nothing here needs a browser.
import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { Backend, SEND_ID } from "./backend.mjs";
import { acts, classify, CLASSES } from "./commands.mjs";
import { compare, shifted, SLICES } from "./contract.mjs";
import { generate, MARKERS } from "./data.mjs";
import { FAULTS } from "./faults.mjs";
import { judge } from "./measure.mjs";
import { SCENARIOS } from "./scenarios.mjs";

const baseline = JSON.parse(readFileSync(new URL("baseline.json", import.meta.url), "utf8"));
const one = (ok, reads = {}) => ({ s: { checks: { c: ok == null ? undefined : { ok } }, reads: { step: reads } } });

test("every backend command has exactly one class", () => {
  const rust = readFileSync(new URL("../../src-tauri/src/lib.rs", import.meta.url), "utf8");
  const list = rust.match(/generate_handler!\[([\s\S]*?)\n\s*\]/)[1].replace(/\/\/.*$/gm, "");
  const commands = list.split(",").map(c => c.trim().split("::").pop()).filter(Boolean).sort();
  expect(commands.length).toBeGreaterThan(100);
  expect(Object.values(CLASSES).flat().sort(), "Put a new command in one list in scripts/ui-baseline/commands.mjs").toEqual(commands);
});

test("a command nobody classified counts as acting", () => {
  expect(classify("made_up")).toBe("unknown");
  expect(acts("made_up")).toBe(true);
  expect(acts("project_chat")).toBe(false);
  // Saves the picture it finds as a file of Council's own.
  expect(classify("clipboard_image")).toBe("local");
  for (const cmd of ["project_chat_send", "thread_answer", "thread_resume", "clipboard_image"]) expect(acts(cmd)).toBe(true);
});

test("every scenario in the baseline still runs, and finished on production", () => {
  // A slice may add scenarios. It can't drop one.
  expect(Object.keys(SCENARIOS)).toEqual(expect.arrayContaining(Object.keys(baseline.scenarios)));
  expect(baseline.dirty).toBe(false);
  for (const s of Object.values(baseline.scenarios)) expect(s.checks["ran to the end"].ok).toBe(true);
});

test("slices and deliberate faults name things that exist", () => {
  const names = Object.keys(SCENARIOS);
  for (const s of Object.values(SLICES)) {
    for (const part of s.scenarios) expect(names.some(n => n.includes(part)), part).toBe(true);
    for (const name of [...Object.keys(s.reads), ...Object.keys(s.unread), ...Object.keys(s.gone)]) expect(names).toContain(name);
    for (const [name, gone] of Object.entries(s.gone)) for (const id of Object.keys(gone)) expect(Object.keys(baseline.scenarios[name].checks)).toContain(id);
  }
  for (const f of FAULTS) expect(names, f.name).toContain(f.scenario);
});

test("only getting worse fails", () => {
  const ok = (was, now) => compare({ scenarios: one(was) }, one(now)).ok;
  expect([ok(true, true), ok(false, true), ok(false, false)]).toEqual([true, true, true]);
  expect(ok(true, false)).toBe(false);
  expect(ok(true, null)).toBe(false);
  // A new check has to pass from its first day.
  expect(compare({ scenarios: {} }, one(false)).ok).toBe(false);
});

test("a check that production fails may not fail for more, or for something else", () => {
  const failing = at => ({ s: { checks: { c: { ok: false, at } }, reads: {} } });
  const ok = (was, now) => compare({ scenarios: failing(was) }, failing(now)).ok;
  expect(ok({ a: 2, b: 1 }, { a: 2, b: 1 })).toBe(true);
  expect(ok({ a: 2, b: 1 }, { a: 1 })).toBe(true);
  expect(ok({ a: 2 }, { a: 3 })).toBe(false);
  expect(ok({ a: 2 }, { b: 1 })).toBe(false);
  expect(ok({ a: 2 }, undefined)).toBe(false);
  expect(ok(undefined, undefined)).toBe(true);
});

test("amounts are compared with production in the same browser, and only amounts may differ from the record", () => {
  const as = c => ({ s: { checks: { c }, reads: {} } });
  const ok = (here, now, record) => compare({ scenarios: as(here) }, as(now), undefined, { scenarios: as(record) }).ok;
  const off = n => ({ ok: false, at: { "pixels off below": n } }), no = { ok: false }, yes = { ok: true };
  // Another browser's text is a little taller, so production itself is 14 pixels off here.
  expect(ok(off(14), off(14), yes)).toBe(true);
  expect(ok(off(14), off(15), yes)).toBe(false);
  // Production here is better than the record. That is what counts.
  expect(ok(off(10), off(14), off(14))).toBe(false);
  expect(ok(yes, off(14), off(14))).toBe(false);
  // Production can't suddenly fail a yes-or-no check: then the harness is broken, and hides nothing.
  expect(ok(no, no, yes)).toBe(false);
  expect(ok(no, no, no)).toBe(true);
  // A new check has to pass, also when production fails it.
  expect(compare({ scenarios: as(no) }, as(no), undefined, { scenarios: {} }).ok).toBe(false);
  expect(shifted({ scenarios: as(yes) }, as(off(14)))).toHaveLength(1);
  expect(shifted({ scenarios: as(yes) }, as(yes))).toEqual([]);
});

test("files are compared with production beside it, and never with a recorded number", () => {
  const files = f => ({ s: { checks: {}, reads: {}, files: { start: f } } });
  const ok = (here, now) => compare({ scenarios: files(here) }, files(now)).ok;
  expect(ok({ "file .js": 1, "file .png": 1 }, { "file .js": 1, "file .png": 1 })).toBe(true);
  expect(ok({ "file .js": 1 }, { "file .js": 1, "file .png": 1 })).toBe(false);
  expect(ok({ "file .js": 2 }, { "file .js": 1 })).toBe(true);
  expect(ok({ "file .js": 2 }, {})).toBe(true);
  expect(compare({ scenarios: files({}) }, { s: { checks: {}, reads: {} } }).ok).toBe(false);
  expect(JSON.stringify(baseline)).not.toContain('"file .');
});

test("what the record has is still missing when both of today's runs leave it out", () => {
  const recorded = { scenarios: { s: { checks: { c: { ok: true }, d: { ok: false } }, reads: { step: { project_chat: 2 }, other: {} }, fileSteps: ["step"] } } };
  const full = () => ({ s: { checks: { c: { ok: true }, d: { ok: false } }, reads: { step: { project_chat: 2 }, other: {} }, files: { step: { "file .js": 1 } } } });
  const without = change => { const both = full(); change(both.s); return compare({ scenarios: both }, both, undefined, recorded, true).worse; };
  expect(without(() => {})).toEqual([]);
  expect(without(s => delete s.checks.c)).toEqual(["s › c: no longer checked"]);
  // Also one that production fails, or a slice could drop it in passing.
  expect(without(s => delete s.checks.d)).toEqual(["s › d: no longer checked"]);
  expect(without(s => delete s.reads.other)).toEqual(['s › reads for "other" are no longer measured']);
  expect(without(s => delete s.reads.step.project_chat)).toEqual(["s › step: project_chat 2 → 0: no longer read at all"]);
  expect(without(s => (s.reads.step.project_chat = 3))).toEqual(["s › step: project_chat 2 → 3"]);
  expect(without(s => delete s.files)).toEqual(['s › files for "step" are no longer measured']);
  expect(compare({ scenarios: {} }, {}, undefined, recorded, true).worse).toEqual(["s: no longer run"]);
  // Some scenarios by themselves are no statement about the others.
  expect(compare({ scenarios: {} }, {}, undefined, recorded).ok).toBe(true);
  expect(Object.values(baseline.scenarios).filter(s => s.fileSteps?.length)).toHaveLength(2);
});

test("a message is held to its destination, text and pictures, whatever its id", async () => {
  const args = { projectId: "p0", text: "x", images: ["image-1"], expectedSeats: ["a1", "a2", false], sendId: "0".repeat(32) };
  const stray = async change => {
    const b = new Backend(generate({ queue: 1 }));
    b.asked.push(["project_chat_send", { ...args, sendId: SEND_ID }]);
    await b.call("project_chat_send", { ...args, ...change });
    return b.unasked().length;
  };
  expect(await stray({})).toBe(0);
  expect(await stray({ sendId: "f".repeat(32) })).toBe(0);
  for (const change of [{ projectId: "p1" }, { images: [] }, { images: ["image-1", "image-2"] }, { text: "y" }, { expectedSeats: ["a2", "a1", false] }, { sendId: "" }, { extra: 1 }]) {
    expect(await stray(change), JSON.stringify(change)).toBe(1);
  }
});

test("an answer's size is counted in bytes, not characters", async () => {
  const b = new Backend(generate({ queue: 1 }));
  const { ok } = await b.call("project_get", { id: "p0" });
  expect(ok.name).toBe("Atlas ‹p0›");
  // Two marks of three bytes each.
  expect(b.calls[0].bytes).toBe(JSON.stringify(ok).length + 4);
});

test("a read that is gone needs a reason", () => {
  const run = slice => compare({ scenarios: one(true, { project_chat: 1 }) }, one(true, {}), slice).ok;
  expect(run()).toBe(false);
  SLICES.test = { scenarios: [], reads: {}, unread: { s: { step: { project_chat: "it is kept" } } }, gone: {} };
  try {
    expect(run("test")).toBe(true);
  } finally {
    delete SLICES.test;
  }
});

test("one action asked for covers one call with the same arguments", async () => {
  const b = new Backend(generate({ queue: 1 }));
  const answer = { id: "p4-w1", itemId: "p4-w1-ask", allow: true };
  b.asked.push(["thread_answer", answer]);
  await b.call("project_chat", { projectId: "p0" });
  await b.call("thread_answer", answer);
  expect(b.unasked()).toEqual([]);
  await b.call("thread_answer", answer);
  await b.call("thread_answer", { ...answer, id: "p4-w1", remember: true });
  await b.call("made_up", {});
  expect(b.unasked().map(c => c.cmd)).toEqual(["thread_answer", "thread_answer", "made_up"]);
});

test("more reads than production fail, fewer don't", () => {
  const ok = (was, now) => compare({ scenarios: one(true, was) }, one(true, now)).ok;
  expect(ok({ project_chat: 1 }, { project_chat: 2 })).toBe(false);
  expect(ok({}, { thread_get: 1 })).toBe(false);
  expect(ok({ project_chat: 2 }, { project_chat: 1 })).toBe(true);
});

test("a slice can explain an extra read or a check that is gone, but not a safety check", () => {
  SLICES.test = { scenarios: [], reads: { s: { step: { thread_get: 1 } } }, unread: {}, gone: { s: { c: "replaced", "x: reaches nothing outside Council": "no" } } };
  try {
    expect(compare({ scenarios: one(true) }, one(null, { thread_get: 1 }), "test").ok).toBe(true);
    expect(compare({ scenarios: one(true) }, one(null, { thread_get: 2 }), "test").ok).toBe(false);
    const safety = ok => ({ s: { checks: { "x: reaches nothing outside Council": ok }, reads: {} } });
    expect(compare({ scenarios: safety({ ok: true }) }, safety(undefined), "test").ok).toBe(false);
    // Even one that production fails.
    expect(compare({ scenarios: safety({ ok: false }) }, safety({ ok: false }), "test").ok).toBe(false);
  } finally {
    delete SLICES.test;
  }
});

test("slower means nearly every paired run lost, by more than noise", () => {
  const ten = f => Array.from({ length: 10 }, (_, i) => f(i));
  const base = ten(i => 100 + i);
  expect(judge(base, ten(i => 130 + i))).toBe("SLOWER");
  expect(judge(base, ten(i => 70 + i))).toBe("faster");
  expect(judge(base, ten(i => 103 + i))).toBe("same");
  expect(judge(base, ten(i => i % 2 ? 160 : 90))).toBe("same");
  expect(judge([1, 2], [50, 60])).toBe("too few runs");
  expect(judge([18, 18], [24, 24], "reads")).toBe("MORE");
  expect(judge([18, 18], [19, 19], "reads")).toBe("a little more");
});

test("each generated project carries only its own marker", () => {
  const d = generate({ queue: 20 });
  for (const t of d.threads) {
    const seen = new Set(JSON.stringify([t.title, d.items[t.id]]).match(MARKERS) ?? []);
    expect([...seen].filter(m => m !== `‹${t.project_id}›`)).toEqual([]);
  }
});
