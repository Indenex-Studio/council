#!/usr/bin/env node
// Council's interface baseline. See docs/ui-baseline.md.
//   node scripts/ui-baseline/run.mjs                    check this tree against baseline.json
//   node scripts/ui-baseline/run.mjs --only keyboard    only scenarios with that in their name
//   node scripts/ui-baseline/run.mjs --faults           show that the checks catch deliberate faults
//   node scripts/ui-baseline/run.mjs --measure --against origin/main     time this tree beside another
//   node scripts/ui-baseline/run.mjs --record           replace baseline.json (production main only)
import { execFile, execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { cpus, tmpdir } from "node:os";
import { join } from "node:path";
import { parseArgs, promisify } from "node:util";
import { compare } from "./contract.mjs";
import { FAULTS } from "./faults.mjs";
import { measure, table } from "./measure.mjs";
import { SCENARIOS } from "./scenarios.mjs";
import { launch, ROOT, serve } from "./window.mjs";

const { values: opt } = parseArgs({ options: { only: { type: "string" }, faults: { type: "boolean" }, measure: { type: "boolean" }, against: { type: "string" },
  runs: { type: "string", default: "8" }, record: { type: "boolean" }, shots: { type: "boolean" }, slice: { type: "string" } } });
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
async function buildCommit(ref) {
  const commit = git("rev-parse", "--verify", ref + "^{commit}");
  const dir = mkdtempSync(join(tmpdir(), "council-ui-"));
  const tree = join(dir, "tree");
  try {
    git("worktree", "add", "--quiet", "--detach", tree, commit);
    if (readFileSync(join(tree, "package-lock.json"), "utf8") === readFileSync(join(ROOT, "package-lock.json"), "utf8")) symlinkSync(join(ROOT, "node_modules"), join(tree, "node_modules"));
    else await run("npm", ["ci"], tree);
    return { commit, dist: await build(tree, "against") };
  } finally {
    rmSync(dir, { recursive: true, force: true });
    git("worktree", "prune");
  }
}

async function scenario(browser, dist, name, before) {
  const site = await serve(dist);
  const t = { browser, site, before, windows: [], reads: {}, checks: {}, shots: opt.shots && OUT, 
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
  return { checks: t.checks, reads: t.reads };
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
const names = Object.keys(SCENARIOS).filter(n => !opt.only || n.includes(opt.only));
if (!names.length) throw new Error(`No scenario has "${opt.only}" in its name`);
mkdirSync(OUT, { recursive: true });
const dirty = !!git("status", "--porcelain");
const commit = git("rev-parse", "HEAD"), tree = git("rev-parse", "HEAD^{tree}");
const [dist, other] = await Promise.all([build(ROOT, "dist"), opt.measure && opt.against ? buildCommit(opt.against) : null]);
const browser = await launch();
const about = { commit, tree, dirty, chromium: browser.version(), node: process.version, cpu: cpus()[0]?.model.trim(), cores: cpus().length };
let failed = false;
try {
  if (opt.faults) {
    const lines = [];
    await inParallel(FAULTS, async f => {
      const { worse } = compare(baseline(), { [f.scenario]: await scenario(browser, dist, f.scenario, f.inject) });
      const caught = worse.map(line => line.split("\n")[0]);
      const ok = caught.some(line => line.includes(f.caughtBy));
      failed ||= !ok;
      lines.push(`${ok ? "caught" : "MISSED"}  ${f.name}: ${f.caughtBy}${ok ? "" : "\n        failed instead: " + (caught.join("; ") || "nothing")}`);
    });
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
    const result = await all(browser, dist, names);
    writeFileSync(join(OUT, "result.json"), JSON.stringify({ ...about, scenarios: result }, null, 1) + "\n");
    if (opt.record) {
      const main = git("merge-base", "HEAD", "origin/main");
      if (git("diff", "--name-only", main, "HEAD", "--", "src", "src-tauri/tauri.conf.json", "src-tauri/src/lib.rs", "src-tauri/src/remote/mod.rs", "public", "index.html", "vite.config.ts", "svelte.config.js", "package.json", "package-lock.json")) throw new Error("The baseline is production: this tree's front end differs from main");
      if (dirty || opt.only) throw new Error("Record the whole baseline from a clean commit");
      const bad = Object.entries(result).filter(([, r]) => !r.checks["ran to the end"].ok).map(([n]) => n);
      if (bad.length) throw new Error("These didn't finish: " + bad.join(", "));
      writeFileSync(BASELINE, JSON.stringify({ ...about, production: main, scenarios: result }, null, 1) + "\n");
    }
    const report = compare(baseline(), result, opt.slice);
    console.log(`Council UI baseline: ${commit.slice(0, 12)}, tree ${tree.slice(0, 12)}${dirty ? ", with uncommitted changes" : ""}\n${report.text}`);
    failed = !report.ok;
  }
} finally {
  await browser.close();
}
process.exitCode = failed ? 1 : 0;
