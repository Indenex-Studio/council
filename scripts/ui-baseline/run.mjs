#!/usr/bin/env node
// Council's interface baseline. See docs/ui-baseline.md.
//   node scripts/ui-baseline/run.mjs                    check this tree against baseline.json
//   node scripts/ui-baseline/run.mjs --only keyboard    only scenarios with that in their name
//   node scripts/ui-baseline/run.mjs --faults           show that the checks catch deliberate faults
//   node scripts/ui-baseline/run.mjs --measure --against origin/main     time this tree beside another
//   node scripts/ui-baseline/run.mjs --browser <path>   use another Chromium, with any of these
//   node scripts/ui-baseline/run.mjs --record           replace baseline.json (production main only)
import { execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { cpus, tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { parseArgs, promisify } from "node:util";
import { compare, shifted } from "./contract.mjs";
import { FAULTS } from "./faults.mjs";
import { measure, table } from "./measure.mjs";
import { SCENARIOS } from "./scenarios.mjs";
import { launch, ROOT, serve } from "./window.mjs";

const { values: opt } = parseArgs({ options: { only: { type: "string" }, faults: { type: "boolean" }, measure: { type: "boolean" }, against: { type: "string" },
  runs: { type: "string", default: "8" }, record: { type: "boolean" }, shots: { type: "boolean" }, slice: { type: "string" }, browser: { type: "string" } } });
const OUT = join(ROOT, "src-tauri/target/ui-baseline");
const BASELINE = new URL("baseline.json", import.meta.url);

const git = (...args) => execFileSync("git", args, { cwd: ROOT, encoding: "utf8" }).trim();
const run = (command, args, cwd) => promisify(execFile)(command, args, { cwd });

/** The production bundle, as `vite build` makes it for the app. */
async function build(root, name) {
  const dist = join(OUT, name);
  await run(join(root, "node_modules/.bin/vite"), ["build", "--outDir", dist, "--emptyOutDir", "--logLevel", "error"], root);
  return dist;
}

/** Another commit's bundle, built in a throwaway worktree. */
async function buildCommit(ref, name) {
  const commit = git("rev-parse", "--verify", ref + "^{commit}");
  const dir = mkdtempSync(join(tmpdir(), "council-ui-"));
  const tree = join(dir, "tree");
  try {
    git("worktree", "add", "--quiet", "--detach", tree, commit);
    if (readFileSync(join(tree, "package-lock.json"), "utf8") === readFileSync(join(ROOT, "package-lock.json"), "utf8")) symlinkSync(join(ROOT, "node_modules"), join(tree, "node_modules"));
    else await run("npm", ["ci"], tree);
    return { commit, dist: await build(tree, name) };
  } finally {
    rmSync(dir, { recursive: true, force: true });
    git("worktree", "prune");
  }
}

async function scenario(browser, dist, name, before, shots = false) {
  const site = await serve(dist);
  const t = { browser, site, before, windows: [], reads: {}, files: {}, checks: {}, shots: shots && opt.shots && OUT,
    /** `at` says how badly a failing check fails: { what: amount }, more is worse. See contract.mjs. */
    check(id, ok, detail, at) {
      if (id in t.checks) throw new Error("Two checks are called " + id);
      t.checks[id] = ok ? { ok: true } : { ok: false, detail, ...(at ? { at } : {}) };
    } };
  try {
    // Only so that a page that never answers fails instead of hanging. Nothing is proven by it.
    let limit;
    await Promise.race([SCENARIOS[name](t), new Promise((_, no) => (limit = setTimeout(() => no(new Error("It never finished")), 120_000)))]).finally(() => clearTimeout(limit));
    t.check("ran to the end", true);
  } catch (e) {
    t.check("ran to the end", false, String(e.message ?? e).slice(0, 1500));
  } finally {
    // Whatever a scenario did last, and whatever that led to, counts as well.
    for (const [n, w] of t.windows.entries()) {
      const name = "the whole visit" + (n ? ` in window ${n + 1}` : "");
      try {
        await w.advance(5000, 500);
        await w.quiet(name);
      } catch (e) {
        t.check(`${name}: ran to the end`, false, String(e.message ?? e).slice(0, 1500));
      }
    }
    for (const w of t.windows) await w.close().catch(() => {});
    await site.close();
  }
  return { checks: t.checks, reads: t.reads, ...(Object.keys(t.files).length ? { files: t.files } : {}) };
}

/** Page time is stopped in every scenario, so running several at once changes how long they take and nothing else. */
async function inParallel(list, each) {
  const waiting = [...list];
  await Promise.all(Array.from({ length: Math.max(1, Math.min(4, cpus().length)) }, async () => {
    while (waiting.length) await each(waiting.shift());
  }));
}

async function all(browser, dist, names) {
  const results = {};
  await inParallel(names, async n => { results[n] = await scenario(browser, dist, n); });
  return Object.fromEntries(names.map(n => [n, results[n]]));
}

const baseline = () => existsSync(BASELINE) ? JSON.parse(readFileSync(BASELINE, "utf8")) : { scenarios: {} };
const names = Object.keys(SCENARIOS).filter(n => !opt.only || opt.faults || n.includes(opt.only));
if (!names.length) throw new Error(`No scenario has "${opt.only}" in its name`);
mkdirSync(OUT, { recursive: true });
const dirty = !!git("status", "--porcelain");
const commit = git("rev-parse", "HEAD"), tree = git("rev-parse", "HEAD^{tree}");
const recorded = baseline();
// Everything is compared with production in this browser, run beside this tree.
const production = opt.record ? git("merge-base", "HEAD", "origin/main") : recorded.production;
const beside = opt.measure ? opt.against : opt.faults || opt.record ? null : production;
const [dist, other] = await Promise.all([build(ROOT, "dist"), beside ? buildCommit(beside, "beside") : null]);
const browser = await launch(opt.browser && resolve(opt.browser));
const about = { commit, tree, dirty, chromium: browser.version(), node: process.version, cpu: cpus()[0]?.model.trim(), cores: cpus().length };
let failed = false;
try {
  if (opt.faults) {
    // Each fault against the same build without it, in this browser, now. What already fails here, or comes and
    // goes by itself, is no catch: the clean page is run twice, and has to agree with itself.
    const chosen = FAULTS.filter(f => !opt.only || f.name.includes(opt.only));
    const needed = [...new Set(chosen.map(f => f.scenario))];
    const clean = await all(browser, dist, needed), again = await all(browser, dist, needed);
    const lines = [];
    for (const n of needed) for (const [a, b] of [[clean, again], [again, clean]]) {
      for (const line of compare({ scenarios: { [n]: a[n] } }, { [n]: b[n] }).worse) lines.push(`UNSTEADY without any fault: ${line}`);
    }
    failed = lines.length > 0;
    const news = {};
    await inParallel(chosen, async f => {
      const { worse } = compare({ scenarios: { [f.scenario]: clean[f.scenario] } }, { [f.scenario]: await scenario(browser, dist, f.scenario, f.inject) });
      const caught = news[f.name] = worse.map(line => line.split("\n")[0]);
      const ok = caught.some(line => line.includes(f.caughtBy));
      failed ||= !ok;
      lines.push(`${ok ? "caught" : "MISSED"}  ${f.name}: ${f.caughtBy}${ok ? "" : "\n        new failures instead: " + (caught.join("; ") || "none")}`);
    });
    writeFileSync(join(OUT, "faults.json"), JSON.stringify({ ...about, clean, newFailures: news }, null, 1) + "\n");
    console.log(lines.sort().join("\n"));
  } else if (opt.measure) {
    const sites = {};
    try {
      if (other) sites[`${opt.against} (${other.commit.slice(0, 7)})`] = await serve(other.dist);
      sites["this tree"] = await serve(dist);
      const result = { ...about, against: other?.commit ?? null, runs: Number(opt.runs), samples: await measure(browser, sites, Number(opt.runs)) };
      writeFileSync(join(OUT, "measure.json"), JSON.stringify(result, null, 1) + "\n");
      const { text, slower } = table(result);
      console.log(text);
      failed = slower.length > 0;
    } finally {
      for (const site of Object.values(sites)) await site.close();
    }
  } else {
    const result = {}, there = {};
    await inParallel([...names.map(n => [result, dist, n]), ...(other ? names.map(n => [there, other.dist, n]) : [])], async ([into, from, n]) => { into[n] = await scenario(browser, from, n, null, into === result); });
    const inOrder = of => Object.fromEntries(names.map(n => [n, of[n]]));
    writeFileSync(join(OUT, "result.json"), JSON.stringify({ ...about, scenarios: inOrder(result), production: other && { commit: other.commit, scenarios: inOrder(there) } }, null, 1) + "\n");
    if (opt.record) {
      if (git("diff", "--name-only", production, "HEAD", "--", "src", "src-tauri/tauri.conf.json", "src-tauri/src/lib.rs", "src-tauri/src/remote/mod.rs", "public", "index.html", "vite.config.ts", "svelte.config.js", "package.json", "package-lock.json")) throw new Error("The baseline is production: this tree's front end differs from main");
      if (dirty || opt.only) throw new Error("Record the whole baseline from a clean commit");
      const bad = Object.entries(result).filter(([, r]) => !r.checks["ran to the end"].ok).map(([n]) => n);
      if (bad.length) throw new Error("These didn't finish: " + bad.join(", "));
      writeFileSync(BASELINE, JSON.stringify({ ...about, production, scenarios: Object.fromEntries(names.map(n => [n, { checks: result[n].checks, reads: result[n].reads,
        // Which steps count files, and not how many: that depends on the browser.
        ...(result[n].files ? { fileSteps: Object.keys(result[n].files) } : {}) }])) }, null, 1) + "\n");
    }
    const report = compare({ scenarios: other ? there : result }, result, opt.slice, baseline(), !opt.only);
    const odd = other ? shifted(baseline(), there) : [];
    console.log(`Council UI baseline: ${commit.slice(0, 12)}, tree ${tree.slice(0, 12)}${dirty ? ", with uncommitted changes" : ""}, Chromium ${browser.version()}\n${report.text}`);
    if (odd.length) console.log(`\nProduction itself differs from the record in this browser (recorded with Chromium ${recorded.chromium}) (${odd.length})\n${odd.map(l => "  - " + l).join("\n")}`);
    const lost = names.filter(n => other && !there[n].checks["ran to the end"].ok);
    if (lost.length) console.log(`\nThe harness no longer drives production in: ${lost.join(", ")}. surface.mjs has to find a control in production and in the slice.`);
    failed = !report.ok || lost.length > 0;
  }
} finally {
  await browser.close();
}
process.exitCode = failed ? 1 : 0;
