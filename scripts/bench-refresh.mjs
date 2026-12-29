// Busy-project benchmark: the production front end in headless Chromium, in Remote mode, against a
// synthetic Council on localhost. No real accounts, projects or models. It measures the web front end
// only: not the desktop window (WebKitGTK over Tauri IPC), SQLite or the Rust commands.
//
//   npx vite build --outDir /some/base     # on the base commit
//   npx vite build --outDir /some/head     # on this one
//   node scripts/bench-refresh.mjs /some/base /some/head [--trials 7] [--link fast,slow] [--http2] [--cpu] [--json out.json]
//
// Needs Playwright with Chromium (preinstalled in the cloud container). Trials alternate which build goes
// first; the first pair of every link is warmup and thrown away. See docs/bench-refresh.md.
import { execFileSync } from "node:child_process";
import { createRequire } from "node:module";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import http2 from "node:http2";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { parseArgs } from "node:util";

const { chromium } = createRequire(import.meta.url)("playwright");
const { values: opt, positionals: builds } = parseArgs({ allowPositionals: true, options: {
  trials: { type: "string", default: "7" }, link: { type: "string", default: "fast,slow" },
  http2: { type: "boolean", default: false }, cpu: { type: "boolean", default: false }, json: { type: "string" },
} });
if (builds.length !== 2) throw new Error("usage: node scripts/bench-refresh.mjs <base dist> <head dist>");

// A phone or laptop over a home upload link is shared bandwidth, so Chromium throttles the page as a whole.
const LINKS = {
  fast: null,
  slow: { offline: false, latency: 40, downloadThroughput: 20e6 / 8, uploadThroughput: 10e6 / 8 },
};
// The worker list shows 12 at a time, so 12 active workers fit on its first page and every row can be checked.
const PROJECTS = 12, ACTIVE = 12, FINISHED = 388, HISTORY = 400;
const EVENTS_PER_SECOND = 30, STATUS_EVERY = 25; // each worker is active 2.5 times a second; 1 in 25 events changes a status
// Projects opened: six for the first time, then A/B/A among them. The clicks are this far apart, however long a visit takes.
const VISITS = [0, 1, 2, 3, 4, 5, 0, 1, 0, 2, 0, 3], VISIT_MS = 1000, FIRST_VISIT_MS = 1500;

// The whole load, in milliseconds from its start. Fixed in advance, so both builds get the same events, messages
// and clicks at the same times, whatever they do with them. The project's newest message comes just before its click.
const SCHEDULE = [
  ...Array.from({ length: (FIRST_VISIT_MS + VISITS.length * VISIT_MS) * EVENTS_PER_SECOND / 1000 }, (_, i) => ({ at: Math.round(i * 1000 / EVENTS_PER_SECOND), kind: "event", n: i + 1 })),
  ...VISITS.flatMap((p, i) => [{ at: FIRST_VISIT_MS + i * VISIT_MS - 100, kind: "message", i, p }, { at: FIRST_VISIT_MS + i * VISIT_MS, kind: "visit", i, p }]),
].sort((a, b) => a.at - b.at);
// The load ends with the last visit's time, and three more updates follow at fixed times: the last of the burst, then
// single ones, far enough apart for everything before to have settled.
const LOAD_MS = FIRST_VISIT_MS + VISITS.length * VISIT_MS, QUIET = 2, QUIET_MS = 6500;

const words = "worker reads the queue then writes a bounded page of results back to the store and checks it ".repeat(40);
const pid = n => `p${n % PROJECTS}`;

/** `start` is when the load starts. Everything already there is older, and each later change is newer than the last. */
function world(start) {
  let last = start;
  const ago = minutes => start - minutes * 60_000;
  const thread = (id, n, extra) => ({ id, project_id: pid(n), number: n + 1, title: `Task ${n + 1}`, task: words.slice(0, 1800),
    backend: "claude", account_id: "a1", model: null, profile: "edit_in_worktree", status: "done", generation: 1, session_id: "s",
    worktree_path: null, branch: `work/${id}`, base: "main", issue: null, pr_url: null, started_at: ago(600 - n), updated_at: ago(600 - n),
    last_activity: null, created_by: "coordinator", error: null, plan: null, extra_allow: [], kind: "worker", visual: false,
    cloud: false, cloud_env: null, cloud_monitor: null, ...extra });
  const workers = Array.from({ length: FINISHED + ACTIVE }, (_, n) => {
    const active = n >= FINISHED;
    return { thread: thread(`w${n}`, n, active ? { status: "working", last_activity: "Starting" } : {}),
      project_name: `Project ${n % PROJECTS}`, account_name: "Synthetic", running: active, archived: false, review_of: null };
  });
  const projects = Array.from({ length: PROJECTS }, (_, n) => ({ id: `p${n}`, name: `Project ${n}`, short: `p${n}`, instructions: "",
    repo_path: null, base_branch: "main", github_repo: null, coordinator_backend: "claude", coordinator_account_id: "a1",
    default_worker_accounts: ["a1"], worker_tools: { mcp_off: [], knowledge_paths: [], player_reports: {} }, coordinator_prompt: "",
    coordinator_rules: "", reviewer_account_id: null, both_reply: false, board: null, created_at: ago(10_000), updated_at: ago(10_000) }));
  const seats = projects.map((p, n) => thread(`c${n}`, n, { kind: "coordinator", status: "idle", title: "Coordinator" }));
  const items = seats.map((s, n) => Array.from({ length: HISTORY }, (_, i) => ({ id: `${s.id}-${i}`, thread_id: s.id,
    kind: i % 4 ? "assistant" : "user", label: i % 4 ? "Coordinator" : "You", text: `**Project ${n}** step ${i}\n\n${words.slice(0, 900)}`,
    data: null, status: null, ref: null, created_at: ago(HISTORY - i) })));
  return { start, workers, projects, seats, items, at: ms => (last = Math.max(last + 1, start + ms)) };
}

const settings = { theme: "system", theme_light: "light", theme_dark: "dark", font: "inter", text_size: 15, ui_zoom: 100, devices: [],
  default_device: "", mcp_servers: [], command_allowlist: [], allowed_sites: [], runner_units: [], user_name: "You", chunked_replies: false };

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".woff2": "font/woff2", ".png": "image/png" };

/** Everything a run does to the server is counted here, so request numbers don't depend on browser timing APIs. */
function serve(dist, state) {
  const stats = { count: {}, bytes: {}, unknown: new Set() };
  const streams = new Set();
  const page = (n, limit = HISTORY) => ({ coordinator: state.seats[n], reviewer: null, coordinator_running: true, reviewer_running: false,
    items: state.items[n].slice(-limit), decisions: [], has_older: limit < state.items[n].length, revision: `r${state.items[n].length}`, unchanged: false });
  const commands = {
    app_info: () => ({ version: "bench" }), settings_get: () => settings, accounts_list: () => [{ id: "a1", kind: "claude", name: "Synthetic", folder: null }],
    setup_status: () => ({ clis: [], accounts: [] }), account_limits: () => [], chats_recent: () => [], artifacts_list: () => [],
    update_status: () => ({ current: "bench", supported: false, auto: false, available: null, ready: null, checked_at: null, error: null, installing: false }),
    projects_list: () => state.projects, workers_list: () => state.workers, decisions_open: () => [], parked_list: () => [], project_group_chats: () => [], design_get: () => ({ enabled: false }),
    backup_status: () => ({ state: { last_at: null, last_commit: null, last_error: null, skipped: [], files: 0, bytes: 0, restored_from: null }, running: false, repo: "", hours: 24, media: false, sync: false, device: "", device_name: "" }),
    project_chat: a => {
      const v = page(Number(a.projectId.slice(1)), a.limit);
      return a.known === v.revision ? { ...v, items: [], unchanged: true } : v;
    },
  };
  const handler = (req, res) => {
    const path = new URL(req.url, "http://x").pathname;
    if (path === "/api/events") {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
      res.write(": open\n\n");
      streams.add(res);
      res.on("close", () => streams.delete(res));
      return;
    }
    const cmd = path.match(/^\/api\/invoke\/(\w+)$/)?.[1];
    if (cmd) {
      let body = "";
      req.on("data", d => (body += d));
      req.on("end", () => {
        stats.count[cmd] = (stats.count[cmd] ?? 0) + 1;
        const run = commands[cmd];
        if (!run) stats.unknown.add(cmd);
        const out = Buffer.from(JSON.stringify(run ? { ok: run(JSON.parse(body || "{}")) ?? null } : { error: "Not in the benchmark" }));
        stats.bytes[cmd] = (stats.bytes[cmd] ?? 0) + out.length;
        res.writeHead(200, { "content-type": "application/json", "cache-control": "no-store" });
        res.end(out);
      });
      return;
    }
    try {
      const file = normalize(path === "/" ? "/index.html" : path);
      const out = readFileSync(join(dist, file));
      res.writeHead(200, { "content-type": TYPES[extname(file)] ?? "application/octet-stream" });
      res.end(out);
    } catch {
      res.writeHead(404);
      res.end();
    }
  };
  const server = opt.http2 ? http2.createSecureServer({ ...certificate(), allowHTTP1: true }, handler) : http.createServer(handler);
  return new Promise(ready => server.listen(0, "127.0.0.1", () => ready({
    stats, url: `${opt.http2 ? "https" : "http"}://127.0.0.1:${server.address().port}/`,
    send: (name, payload) => { for (const s of streams) s.write(`data: ${JSON.stringify({ name, payload })}\n\n`); },
    close: () => new Promise(done => { for (const s of streams) s.end(); server.close(done); server.closeAllConnections?.(); }),
  })));
}

let cert;
function certificate() {
  if (cert) return cert;
  const dir = mkdtempSync(join(tmpdir(), "bench-refresh-"));
  try {
    execFileSync("openssl", ["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "2", "-subj", "/CN=127.0.0.1",
      "-keyout", join(dir, "key"), "-out", join(dir, "cert")], { stdio: "ignore" });
    return (cert = { key: readFileSync(join(dir, "key")), cert: readFileSync(join(dir, "cert")) });
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const sleep = ms => new Promise(done => setTimeout(done, ms));
const PANE = ".pane .wrow";

async function trial(browser, dist, link) {
  const state = world(Date.now() + 4000); // after the page has opened
  const server = await serve(dist, state);
  const context = await browser.newContext({ viewport: { width: 1400, height: 900 }, ignoreHTTPSErrors: true, serviceWorkers: "block" });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", e => errors.push(String(e)));
  // Looking at every frame for what is on screen costs time itself, and more for a build that shows it later. So
  // --cpu measures processor time in trials of their own, with the same schedule and nothing added to the page.
  // Requests waiting in the browser never show up at the server, so count them where they start.
  if (!opt.cpu) await page.addInitScript(() => {
    const real = window.fetch;
    window.__reads = { live: 0, peak: 0 };
    window.fetch = async (...args) => {
      const mine = String(args[0]).endsWith("/workers_list"), r = window.__reads;
      if (!mine) return real(...args);
      r.peak = Math.max(r.peak, ++r.live);
      try {
        const reply = await real(...args);
        const body = await reply.arrayBuffer();
        return new Response(body, { status: reply.status, headers: reply.headers });
      } finally { r.live--; }
    };
  });
  const cdp = await context.newCDPSession(page);
  await cdp.send("Performance.enable");
  try {
    await page.goto(server.url);
    await page.waitForFunction(([sel, n]) => document.querySelectorAll(sel).length === n && document.querySelectorAll(".switcher .project").length === 12, [PANE, ACTIVE]);
    await sleep(500);
    if (LINKS[link]) {
      await cdp.send("Network.enable");
      await cdp.send("Network.emulateNetworkConditions", LINKS[link]);
    }
    await page.evaluate(() => {
      // On screen: laid out, inside the window and not clipped or covered. Text that is only in the page doesn't count.
      window.__visible = el => {
        if (!el) return false;
        const r = el.getBoundingClientRect(), x = r.left + Math.min(r.width / 2, 20), y = r.top + r.height / 2;
        return r.width > 0 && r.height > 0 && el.checkVisibility({ opacityProperty: true, visibilityProperty: true }) && el.contains(document.elementFromPoint(x, y));
      };
      // Runs in the page, so the automation round trip isn't part of the time. The time is that of the frame which
      // shows it. Null if it isn't shown in time.
      window.__until = (test, limit, act) => new Promise(done => {
        const start = performance.now();
        act?.();
        const look = () => {
          if (test()) requestAnimationFrame(() => done(performance.now() - start));
          else if (performance.now() - start > limit) done(null);
          else requestAnimationFrame(look);
        };
        requestAnimationFrame(look);
      });
    });

    const metrics = async () => Object.fromEntries((await cdp.send("Performance.getMetrics")).metrics.map(m => [m.name, m.value]));
    // SQLite is written before the event goes out, as in Rust.
    const sent = [];
    const send = (t, at, event) => {
      sent.push([at, t.id, event.kind, event.status ?? event.text ?? event.item.id]);
      server.send("thread-event", { thread_id: t.id, generation: 1, project_id: t.project_id, account_id: "a1", thread_kind: t.kind, ...event });
    };
    const steps = {
      event({ at, n }) {
        const t = state.workers[FINISHED + n % ACTIVE].thread;
        t.updated_at = state.at(at);
        if (n % STATUS_EVERY === 0) {
          t.status = t.status === "working" ? "idle" : "working";
          if (t.status === "idle") t.last_activity = null;
          send(t, at, { kind: "status", status: t.status, error: null, turn_id: `t${n}` });
        } else {
          t.last_activity = `Step ${n} of ${t.title}`;
          send(t, at, { kind: "activity", text: t.last_activity });
        }
      },
      message({ at, i, p }) {
        const seat = state.seats[p];
        const item = { id: `${seat.id}-new${i}`, thread_id: seat.id, kind: "assistant", label: "Coordinator", text: newest(i, p), data: null, status: null, ref: null, created_at: state.at(at) };
        state.items[p].push(item);
        send(seat, at, { kind: "item", item });
      },
      // The click. It ends when this project's newest message is on screen, or when the next click takes the page away.
      visit: ({ i, p }) => visits.push(opt.cpu ? page.evaluate(p => document.querySelectorAll(".switcher .project")[p].click(), p) : page.evaluate(([p, text, limit]) => window.__until(
        () => document.querySelector(".switcher .project.active .t")?.textContent === `Project ${p}` &&
          window.__visible([...document.querySelectorAll("main.centre p")].findLast(e => e.textContent === text)),
        limit, () => document.querySelectorAll(".switcher .project")[p].click()), [p, newest(i, p), VISIT_MS - 50])),
    };
    const newest = (i, p) => `Newest message ${i} in project ${p}`;
    const visits = [];
    if (Date.now() > state.start) throw new Error("the page opened too slowly for the schedule");
    await sleep(state.start - Date.now());
    // The window opens here: after the page has loaded and waited, right before the first event.
    const before = opt.cpu ? await metrics() : null;
    const start = { count: { ...server.stats.count }, bytes: { ...server.stats.bytes } };
    if (!opt.cpu) await page.evaluate(() => { window.__reads.peak = window.__reads.live; });
    const began = performance.now();
    const until = ms => sleep(Math.max(0, ms - (performance.now() - began)));
    let late = 0;
    for (const step of SCHEDULE) {
      const wait = step.at - (performance.now() - began);
      if (wait > 1) await sleep(wait);
      late = Math.max(late, performance.now() - began - step.at);
      steps[step.kind](step);
    }
    const times = await Promise.all(visits);
    await until(LOAD_MS);
    if (opt.cpu) {
      // Chromium's own clock, read together with the counters. The first window is the load. The second is as long
      // for both builds and holds the reads that a slow link still owes when the load ends.
      const used = (a, k) => 1000 * (a[k] - before[k]);
      const loaded = await metrics();
      await until(LOAD_MS + QUIET_MS);
      const settled = await metrics();
      if (used(loaded, "Timestamp") > LOAD_MS + 250 || used(settled, "Timestamp") > LOAD_MS + QUIET_MS + 250) throw new Error("the measured window is too long");
      if (server.stats.unknown.size || errors.length) throw new Error([...server.stats.unknown, ...errors].join("; "));
      return {
        sent: JSON.stringify(sent), late,
        "main thread during the load, ms": [used(loaded, "TaskDuration")], "script during the load, ms": [used(loaded, "ScriptDuration")],
        "main thread until settled, ms": [used(settled, "TaskDuration")], "script until settled, ms": [used(settled, "ScriptDuration")],
      };
    }
    const count = structuredClone(server.stats.count), bytes = structuredClone(server.stats.bytes);
    const peak = await page.evaluate(() => window.__reads.peak);

    // The last update of the burst, then single updates once it is quiet: from sending each one until every row
    // has the server's status and activity, and the changed row is on screen.
    const settle = async (t, at) => {
      if (performance.now() - began > at + 100) throw new Error("the update before took too long for the schedule");
      await until(at);
      Object.assign(t, { status: "failed", error: "synthetic", last_activity: null, updated_at: state.at(at) });
      const truth = state.workers.slice(FINISHED).map(({ thread: t }) => [`T${t.number}`, { failed: "Failed", working: "Running", idle: "Turn finished" }[t.status], t.last_activity ?? ""]);
      const shown = page.evaluate(([sel, truth, changed]) => window.__until(() => {
        const rows = [...document.querySelectorAll(sel)];
        return JSON.stringify(rows.map(r => [r.querySelector(".num").textContent, r.querySelector(".status strong").textContent,
          r.querySelector(".activity")?.textContent ?? ""]).sort()) === truth && window.__visible(rows.find(r => r.querySelector(".num").textContent === changed));
      }, 60_000), [PANE, JSON.stringify(truth.sort()), `T${t.number}`]);
      send(t, at, { kind: "status", status: "failed", error: "synthetic", turn_id: "end" });
      const ms = await shown;
      if (ms === null) throw new Error("the last update never showed");
      return ms;
    };
    const final = await settle(state.workers.at(-1).thread, LOAD_MS), quiet = [];
    for (let i = 1; i <= QUIET; i++) quiet.push(await settle(state.workers.at(-1 - i).thread, LOAD_MS + i * QUIET_MS));
    const rank = { failed: 1, working: 2 };
    const truth = state.workers.slice(FINISHED).map(w => w.thread)
      .sort((a, b) => (rank[a.status] ?? 4) - (rank[b.status] ?? 4) || b.updated_at - a.updated_at).map(t => [`T${t.number}`]);
    await sleep(3500);
    // The pane lists the open project's workers first, then by need and latest activity.
    const open = new Set(state.workers.filter(w => w.thread.project_id === pid(VISITS.at(-1))).map(w => `T${w.thread.number}`));
    const expected = [...truth.filter(t => open.has(t[0])), ...truth.filter(t => !open.has(t[0]))].map(t => t[0]).join();
    const order = await page.evaluate(sel => [...document.querySelectorAll(`${sel} .num`)].map(e => e.textContent).join(), PANE);
    if (order !== expected) throw new Error("rows are in a different order than the server's");
    if (errors.length) throw new Error("page errors: " + errors.join("; "));
    if (server.stats.unknown.size) throw new Error("commands the benchmark doesn't answer: " + [...server.stats.unknown]);
    const delta = (a, b, k) => (a[k] ?? 0) - (b[k] ?? 0);
    return {
      sent: JSON.stringify(sent), late,
      // A visit the next click overtook is counted as if it had shown just then, and also on its own line.
      cold: times.slice(0, 6).map(ms => ms ?? VISIT_MS), warm: times.slice(6).map(ms => ms ?? VISIT_MS),
      "visits not shown before the next click": [times.filter(ms => ms === null).length], final: [final], quiet,
      "workers_list reads": [delta(count, start.count, "workers_list")],
      "workers_list at once": [peak],
      "workers_list MB": [delta(bytes, start.bytes, "workers_list") / 1e6],
      "project_chat reads": [delta(count, start.count, "project_chat")],
    };
  } finally {
    await context.close();
    await server.close();
  }
}

const quantile = (sorted, q) => sorted[Math.min(sorted.length - 1, Math.ceil(q * sorted.length) - 1)];
const names = ["base", "head"];
let workload, late = 0;
const report = { transport: opt.http2 ? "HTTP/2" : "HTTP/1.1", trials: Number(opt.trials), node: process.version, links: {} };
const browser = await chromium.launch();
report.chromium = browser.version();
try {
  for (const link of opt.link.split(",")) {
    if (!(link in LINKS)) throw new Error("no such link: " + link);
    const all = [{}, {}];
    for (let i = -1; i < report.trials; i++) {
      for (const which of i % 2 ? [1, 0] : [0, 1]) {
        const { sent, late: behind, ...r } = await trial(browser, builds[which], link);
        // Every trial of both builds must have had exactly the same events, or the comparison means nothing.
        if (sent !== (workload ??= sent)) throw new Error("trials had different workloads");
        late = Math.max(late, behind);
        if (i < 0) continue;
        for (const [k, v] of Object.entries(r)) (all[which][k] ??= []).push(...v);
      }
      process.stderr.write(`${link} ${i + 1}/${report.trials}\n`);
    }
    report.links[link] = Object.fromEntries(all.map((r, i) => [names[i], r]));
    console.log(`\n${link} link, ${report.transport}, ${report.trials} trials per build`);
    console.log("| Measure | n | base median | base p95 | base max | head median | head p95 | head max |\n|---|---|---|---|---|---|---|---|");
    for (const k of Object.keys(all[0])) {
      const cells = all.map(r => { const s = [...r[k]].sort((a, b) => a - b); return [quantile(s, 0.5), quantile(s, 0.95), s.at(-1)].map(x => x.toFixed(1)).join(" | "); });
      const label = { cold: "first visit, ms", warm: "return visit, ms", final: "last update of the burst shown, ms", quiet: "single quiet update shown, ms" }[k] ?? k;
      console.log(`| ${label} | ${all[0][k].length} | ${cells.join(" | ")} |`);
    }
  }
} finally {
  await browser.close();
}
Object.assign(report, { events: JSON.parse(workload).length, latestStepMs: late });
console.log(`\nEvery trial: the same ${report.events} events. The latest step came ${late.toFixed(0)} ms after its time.`);
if (opt.json) writeFileSync(opt.json, JSON.stringify(report, null, 1));
