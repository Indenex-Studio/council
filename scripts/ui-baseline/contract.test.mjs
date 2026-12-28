// Runs with the front-end tests. Nothing here needs a browser.
import { readFileSync } from "node:fs";
import { expect, test } from "vitest";
import { acts, classify, CLASSES } from "./commands.mjs";
import { compare, SLICES } from "./contract.mjs";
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
  for (const cmd of ["project_chat_send", "thread_answer", "thread_resume"]) expect(acts(cmd)).toBe(true);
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
    for (const name of [...Object.keys(s.reads), ...Object.keys(s.gone)]) expect(names).toContain(name);
    for (const [name, gone] of Object.entries(s.gone)) for (const id of Object.keys(gone)) expect(Object.keys(baseline.scenarios[name].checks)).toContain(id);
  }
  // A fault that aims at a check production already fails would prove nothing.
  for (const f of FAULTS) expect(Object.entries(baseline.scenarios[f.scenario].checks).some(([id, c]) => id.endsWith(f.caughtBy) && c.ok), f.name).toBe(true);
});

test("only getting worse fails", () => {
  const ok = (was, now) => compare({ scenarios: one(was) }, one(now)).ok;
  expect([ok(true, true), ok(false, true), ok(false, false)]).toEqual([true, true, true]);
  expect(ok(true, false)).toBe(false);
  expect(ok(true, null)).toBe(false);
  // A new check has to pass from its first day.
  expect(compare({ scenarios: {} }, one(false)).ok).toBe(false);
});

test("more reads than production fail, fewer don't", () => {
  const ok = (was, now) => compare({ scenarios: one(true, was) }, one(true, now)).ok;
  expect(ok({ project_chat: 1 }, { project_chat: 2 })).toBe(false);
  expect(ok({}, { thread_get: 1 })).toBe(false);
  expect(ok({ project_chat: 2 }, { project_chat: 1 })).toBe(true);
});

test("a slice can explain an extra read or a check that is gone, but not a safety check", () => {
  SLICES.test = { scenarios: [], reads: { s: { step: { thread_get: 1 } } }, gone: { s: { c: "replaced", "x: reaches nothing outside Council": "no" } } };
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
});

test("each generated project carries only its own marker", () => {
  const d = generate({ queue: 20 });
  for (const t of d.threads) {
    const seen = new Set(JSON.stringify([t.title, d.items[t.id]]).match(MARKERS) ?? []);
    expect([...seen].filter(m => m !== `‹${t.project_id}›`)).toEqual([]);
  }
});
