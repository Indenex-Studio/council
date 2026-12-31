// Startup and first-use timings of production builds in headless Chromium. Synthetic data only.
//
//   npm ci && npx vite build --outDir /tmp/head
//   node scripts/bench-startup.mjs base=/tmp/base head=/tmp/head [--trials 30] [--cpu 4] [--net 10,40] [--json out.json]
//   node scripts/bench-startup.mjs head=/tmp/head --check   (no timings: is code shown exactly, and selections kept?)
//
// Needs Node 22+ and Playwright with Chromium. How to build the base, and what this can't show: docs/startup-bench.md.
//
// Each build is served the way Council Remote serves it: uncompressed, hashed assets cached forever.
// It is the Remote page in Chromium, not the desktop window (WebKitGTK, Tauri IPC, embedded assets).
// Every build gets the same backend, src/lib/devmock.ts of this checkout without its artificial delay.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { cpus, tmpdir } from "node:os";
import { extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { build } from "vite";

const root = fileURLToPath(new URL("..", import.meta.url));
const { values: opt, positionals } = parseArgs({ allowPositionals: true, options: {
  trials: { type: "string", default: "30" }, warmup: { type: "string", default: "3" },
  cpu: { type: "string", default: "1" }, net: { type: "string" }, json: { type: "string" },
  check: { type: "boolean", default: false },
} });
const builds = positionals.map(p => {
  const at = p.indexOf("=");
  const dir = resolve(p.slice(at + 1));
  assert(at > 0 && existsSync(join(dir, "index.html")), `Expected name=<folder with a production build>, got ${p}`);
  return { name: p.slice(0, at), dir };
});
assert(builds.length, "Name at least one build, such as head=dist");
const trials = Number(opt.trials), warmup = Number(opt.warmup), cpu = Number(opt.cpu);
assert(trials > 0 && warmup >= 0 && cpu >= 1);

const require = createRequire(import.meta.url);
let playwright;
try {
  playwright = require("playwright");
} catch {
  throw new Error("Playwright isn't installed here. Run this where it is (NODE_PATH works); it is not a dependency of Council.");
}

// ---- synthetic backend ---------------------------------------------------------------------------
const bundled = await build({
  configFile: false, root, logLevel: "error",
  plugins: [{ name: "no-delay", transform(code, id) {
    if (!id.endsWith("/devmock.ts")) return;
    assert(code.includes("await wait(150);"), "devmock.ts changed its artificial delay");
    return code.replace("await wait(150);", "");
  } }],
  build: { ssr: "src/lib/devmock.ts", write: false, target: "es2022" },
});
globalThis.window = globalThis;
const mock = await import("data:text/javascript;base64," + Buffer.from(bundled.output[0].code).toString("base64"));
const LAST = "Synthetic reply 39";
const history = Array.from({ length: 40 }, (_, i) => ({
  id: `b${i}`, thread_id: "c1", label: i % 2 ? "Claude" : "You", kind: i % 2 ? "assistant" : "user",
  text: `Synthetic reply ${i}\n\n- **bold** and \`code\`\n- [link](https://example.com/${i})\n\n\`\`\`rust\nfn step_${i}() -> u32 { ${i} }\n\`\`\``,
  data: null, status: null, ref: null, created_at: 1_700_000_000_000 + i * 60_000,
}));
const source = Array.from({ length: 300 }, (_, i) => `/// Step ${i}\npub fn step_${i}(n: u32) -> String { format!("{}", n + ${i}) }`).join("\n");
async function answer(cmd, args) {
  if (cmd === "files_list") return [{ name: "steps.rs", size: source.length, modified: 0, kind: "text" }];
  if (cmd === "file_read") return { kind: "text", content: source, truncated: false };
  const value = await mock.mockInvoke(cmd, args);
  if (cmd === "project_chat") return { ...value, items: history, has_older: true, unchanged: false };
  return value;
}

// ---- server --------------------------------------------------------------------------------------
const MIME = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".woff2": "font/woff2",
  ".woff": "font/woff", ".png": "image/png", ".webmanifest": "application/manifest+json" };
async function serve(dir) {
  const server = createServer(async (req, res) => {
    const path = new URL(req.url, "http://x").pathname;
    if (path === "/api/events") {
      res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-cache" });
      return void res.write(":ok\n\n");
    }
    if (path.startsWith("/api/invoke/")) {
      let body = "";
      for await (const part of req) body += part;
      const reply = await answer(path.slice(12), JSON.parse(body || "{}")).then(ok => ({ ok: ok ?? null }), e => ({ error: String(e) }));
      res.writeHead(200, { "content-type": "application/json" });
      return void res.end(JSON.stringify(reply));
    }
    if (path.startsWith("/api/visual/")) { // The stand-in's pictures: the smallest valid GIF.
      res.writeHead(200, { "content-type": "image/gif", "cache-control": "no-store" });
      return void res.end(Buffer.from("R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7", "base64"));
    }
    const file = path === "/" ? "/index.html" : path;
    if (file.includes("..") || !existsSync(join(dir, file))) return void res.writeHead(404).end();
    res.writeHead(200, { "content-type": MIME[extname(file)] ?? "application/octet-stream",
      "cache-control": file.startsWith("/assets/") ? "public, max-age=31536000, immutable" : "no-cache" });
    res.end(readFileSync(join(dir, file)));
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  return { server, url: `http://127.0.0.1:${server.address().port}/` };
}

// ---- in the page: act the moment something appears, so polling adds nothing -----------------------
function driver(last) {
  const long = [];
  try { new PerformanceObserver(l => long.push(...l.getEntries().map(e => e.duration))).observe({ type: "longtask", buffered: true }); } catch {}
  const when = find => new Promise(done => {
    const look = () => { const hit = find(); if (hit) { seen.disconnect(); done(hit); } return hit; };
    const seen = new MutationObserver(look);
    seen.observe(document, { childList: true, subtree: true, attributes: true, characterData: true });
    look();
  });
  const drawn = () => new Promise(done => requestAnimationFrame(() => setTimeout(() => done(performance.now()))));
  const button = (within, text) => [...document.querySelectorAll(`${within} button`)].find(b => b.textContent.includes(text));
  window.__startup = (async () => {
    const project = await when(() => document.querySelector(".switcher button.project"));
    const listed = await drawn();
    project.click();
    // The newest reply is there, and the composer takes text.
    const box = await when(() => document.querySelector("main .assistant") && document.querySelector("main").textContent.includes(last)
      && document.querySelector('main textarea[aria-label="Message"]:not(:disabled)'));
    box.focus();
    const chat = await drawn();
    return { listed, chat, blocked: long.reduce((sum, d) => sum + Math.max(0, d - 50), 0) };
  })();
  window.__code = async () => {
    const show = async () => {
      const file = await when(() => button("main", "steps.rs"));
      const from = performance.now();
      file.click();
      // Watched side by side, so colours that arrive with the text are timed to the same frame.
      const shown = find => when(find).then(drawn).then(at => at - from);
      const [text, colour] = await Promise.all([
        shown(() => document.querySelector(".pane .code .src")?.textContent.includes("step_299")),
        shown(() => document.querySelector(".pane .code .hljs-keyword")),
      ]);
      return { text, colour };
    };
    // In the Library menu; at the foot of the rail in older versions.
    if (!button("nav.sidebar", "Files")) {
      button("header nav", "Library").click();
      await when(() => button("header nav .menu", "Files"));
    }
    (button("nav.sidebar", "Files") ?? button("header nav .menu", "Files")).click();
    const first = await show();
    button(".pane", "Workers").click();
    await when(() => !document.querySelector(".pane .code"));
    const again = await show();
    return { firstText: first.text, firstColour: first.colour, againText: again.text, againColour: again.colour };
  };
}

async function visit(context, url, measured) {
  const page = await context.newPage();
  const failures = [];
  page.on("pageerror", e => failures.push(String(e)));
  page.on("console", m => { if (m.type() === "error") failures.push(m.text()); });
  const cdp = await context.newCDPSession(page);
  // Visits that only fill the caches needn't be slowed down.
  if (measured && cpu > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: cpu });
  if (measured && opt.net) {
    const [mbit, rtt] = opt.net.split(",").map(Number);
    await cdp.send("Network.enable");
    await cdp.send("Network.emulateNetworkConditions", { offline: false, latency: rtt, downloadThroughput: mbit * 125_000, uploadThroughput: mbit * 125_000 });
  }
  await page.addInitScript(driver, LAST);
  await page.goto(url, { waitUntil: "commit" });
  const result = await page.evaluate(() => window.__startup);
  Object.assign(result, await page.evaluate(() => {
    const js = performance.getEntriesByType("resource").filter(r => r.name.endsWith(".js"));
    return { scriptKB: js.reduce((sum, r) => sum + r.decodedBodySize, 0) / 1000 };
  }));
  Object.assign(result, await page.evaluate(() => window.__code()));
  assert.deepEqual(failures, [], "The page reported errors");
  await page.close();
  return result;
}

// ---- check: exact text and selections in code previews -------------------------------------------
async function check(b) {
  const starts = ["", "\f\n", "\n\f", "\f", "\n", "\n\n", " \t", "\r\n\f\r", "\0\f\n", "\v\n", "\u00a0", "\u2028\n", "\ufeff"];
  const every = Array.from({ length: 0x10000 }, (_, i) => i >= 0xd800 && i < 0xe000 ? "" : String.fromCharCode(i) + (i % 64 ? "" : "\n")).join("");
  const files = [
    ...starts.map(s => [s, "rust"]), ...starts.map(s => [s, "unknown"]),
    ...Array.from({ length: 32 }, (_, i) => [String.fromCharCode(i) + "\n", "rust"]),
  ].map(([s, lang]) => [`${s}fn main() {}\n${s}`, lang]);
  files.push(["\f\n// <script>window.hit = 1</script><img src=x onerror='window.hit = 1'> &lt; &amp;\nfn main() {}\n", "rust"], ["\f\nfn main() {}\n// " + every, "rust"]);
  const shown = code => code.replace(/\r\n?/g, "\n").replaceAll("\0", "\uFFFD");

  const browser = await playwright.chromium.launch();
  let kept = 0;
  for (const [code, lang] of files) {
    const artifact = await mock.mockInvoke("artifact_create", { req: { title: "code", kind: "code", lang, content: code, message_id: null } });
    const page = await browser.newPage();
    // Hold every script the page asks for after startup, so the text is selected while it is still plain.
    let release;
    const held = new Promise(done => (release = done));
    await page.route("**/assets/*.js", async route => {
      if (!route.request().url().includes("/index-")) await held;
      await route.continue();
    });
    await page.goto(`${b.url}#/popout/artifact/${artifact.id}`);
    const view = page.locator(".popout code.hljs");
    await view.waitFor();
    const label = JSON.stringify(code.slice(0, 12));
    assert.equal(await view.locator("span").count(), 0, `${label}: coloured before the highlighter came`);
    assert.equal(await view.evaluate(e => e.textContent), shown(code), `${label}: plain text`);
    // A real double-click on "main", as a person would select it.
    const at = await view.evaluate(e => {
      const text = [...e.childNodes].find(n => n.nodeType === 3), from = text.data.indexOf("main");
      const range = document.createRange();
      range.setStart(text, from);
      range.setEnd(text, from + 4);
      e.closest(".code").scrollIntoView({ block: "start" });
      const box = range.getBoundingClientRect();
      return [box.x + box.width / 2, box.y + box.height / 2];
    });
    await page.mouse.dblclick(...at);
    assert.equal(await page.evaluate(() => getSelection().toString()), "main", `${label}: selected`);
    release();
    await view.locator("span").first().waitFor({ state: "attached" });
    await page.evaluate(() => new Promise(done => requestAnimationFrame(() => setTimeout(done))));
    assert.equal(await view.evaluate(e => e.textContent), shown(code), `${label}: coloured text`);
    assert.equal(await page.evaluate(() => getSelection().toString()), "main", `${label}: selection after colouring`);
    assert.deepEqual(await view.evaluate(e => [...e.querySelectorAll("*")].filter(t => t.localName !== "span" || t.getAttributeNames().join() !== "class").length), 0, `${label}: only spans`);
    assert.equal(await page.evaluate(() => window.hit), undefined);
    await page.close();
    kept++;
  }
  await browser.close();
  console.log(`${b.name}: ${kept} files shown exactly, before and after colouring, with "main" still selected`);
}
if (opt.check) {
  for (const b of builds) await check(Object.assign(b, await serve(b.dir)));
  process.exit(0);
}

// ---- trials --------------------------------------------------------------------------------------
let chromium = "?";
const samples = Object.fromEntries(builds.map(b => [b.name, { cold: [], warm: [] }]));
for (const b of builds) Object.assign(b, await serve(b.dir));
for (let t = -warmup; t < trials; t++) {
  // Interleaved, and in reverse order every other round.
  for (const b of t % 2 ? [...builds].reverse() : builds) {
    // Cold: a new browser profile, with no HTTP or compiled-code cache. Warm: the browser restarted on
    // that profile, after enough visits for Chromium to keep compiled code.
    const profile = mkdtempSync(join(tmpdir(), "council-startup-"));
    const open = () => playwright.chromium.launchPersistentContext(profile, { viewport: { width: 1280, height: 800 } });
    let context = await open();
    chromium = context.browser()?.version() ?? chromium;
    const cold = await visit(context, b.url, true);
    await visit(context, b.url, false);
    await visit(context, b.url, false);
    await context.close();
    context = await open();
    const warm = await visit(context, b.url, true);
    await context.close();
    rmSync(profile, { recursive: true, force: true });
    if (t >= 0) { samples[b.name].cold.push(cold); samples[b.name].warm.push(warm); }
  }
}
for (const b of builds) { b.server.closeAllConnections(); b.server.close(); }

const quantile = (xs, q) => { const s = [...xs].sort((a, b) => a - b), i = (s.length - 1) * q, lo = Math.floor(i); return s[lo] + (s[Math.ceil(i)] - s[lo]) * (i - lo); };
// 95% interval for the median of the paired differences, from the binomial distribution of ranks: no
// random resampling and no assumption about their shape. Null when there are too few trials for one.
function interval(diffs) {
  const s = [...diffs].sort((a, b) => a - b), n = s.length;
  let k = 0;
  for (let p = 0.5 ** n, tail = p; tail <= 0.025; k++) tail += (p *= (n - k) / (k + 1));
  return k ? [s[k - 1], s[n - k]] : null;
}
const signed = x => (x > 0 ? "+" : "") + x.toFixed(1);
const LABELS = { listed: "Projects listed", chat: "Project chat usable", blocked: "Long tasks over 50 ms", scriptKB: "Script loaded by then (kB)",
  firstText: "Code file, 1st open: text", firstColour: "Code file, 1st open: colours", againText: "Code file, 2nd open: text", againColour: "Code file, 2nd open: colours" };
console.log(`Chromium ${chromium}, Node ${process.version}, ${cpus()[0].model} x${cpus().length}, CPU slowdown ${cpu}x, network ${opt.net ?? "loopback"}`);
for (const b of builds) {
  const hash = createHash("sha256");
  for (const f of readdirSync(b.dir, { recursive: true }).map(String).sort()) if (extname(f)) hash.update(f).update(readFileSync(join(b.dir, f)));
  console.log(`${b.name}: build sha256 ${hash.digest("hex").slice(0, 16)}`);
}
console.log(`\nn = ${trials} per cell, interleaved, after ${warmup} discarded rounds. ms, median / p95.\n`);
console.log("Change: median of the paired differences against the first build, with its 95% interval.\n");
const [first, ...others] = builds;
for (const phase of ["cold", "warm"]) {
  const heads = [...builds.map(b => b.name), ...others.map(b => `${b.name} change`)];
  console.log(`| ${phase} | ${heads.join(" | ")} |\n|---|${heads.map(() => "---:|").join("")}`);
  for (const [key, label] of Object.entries(LABELS)) {
    const values = b => samples[b.name][phase].map(r => r[key]);
    const before = values(first);
    const cells = builds.map(b => `${quantile(values(b), 0.5).toFixed(1)} / ${quantile(values(b), 0.95).toFixed(1)}`);
    for (const b of others) {
      const diffs = values(b).map((x, i) => x - before[i]);
      const range = interval(diffs);
      cells.push(signed(quantile(diffs, 0.5)) + (range ? ` [${range.map(signed).join(", ")}]` : ""));
    }
    console.log(`| ${label} | ${cells.join(" | ")} |`);
  }
  console.log();
}
if (opt.json) writeFileSync(opt.json, JSON.stringify({ chromium, node: process.version, cpu, net: opt.net ?? null, trials, warmup, samples }, null, 1));
