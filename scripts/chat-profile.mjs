// Profiles long project and worker chats in production builds, in real Chromium. See docs/chat-profile.md.
// The numbers describe Chromium in this container. They are not measurements of the desktop window.
import { createRequire } from "node:module";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { cpus } from "node:os";
import { extname, join, normalize } from "node:path";
import { parseArgs } from "node:util";
import { writeFileSync } from "node:fs";
import { build } from "vite";

const { values: o } = parseArgs({ options: {
  build: { type: "string", multiple: true }, trials: { type: "string", default: "3" }, chars: { type: "string", default: "16000" },
  items: { type: "string", default: "1200" }, view: { type: "string", multiple: true }, chat: { type: "string", multiple: true },
  only: { type: "string", multiple: true }, phase: { type: "string", multiple: true }, throttle: { type: "string", default: "1" }, cpuprofile: { type: "string" }, json: { type: "string" },
  reply: { type: "string", default: "mixed" },
} });
const builds = (o.build ?? ["head=dist"]).map(b => { const [name, dir] = b.split("="); return { name, dir }; });
const VIEWS = {
  desktop: { transport: "tauri", viewport: { width: 1440, height: 900 } },
  // The layout a paired phone gets, over Council Remote's own transport code.
  phone: { transport: "remote", viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true, deviceScaleFactor: 1 },
};
const views = o.view ?? ["desktop", "phone"], chats = o.chat ?? ["project", "worker"];
const parts = o.only ?? ["scroll", "stream", "tools", "notes", "older", "switch", "offscreen"];
// "cold" measures the first chat a fresh page opens. "warm" first visits both chats and streams a short reply.
const phases = o.phase ?? ["cold", "warm"];
const has = part => parts.includes(part);

const { chromium } = createRequire(import.meta.url)("playwright");
const [{ output }] = [await build({ configFile: false, logLevel: "silent", build: { write: false, minify: false,
  lib: { entry: new URL("./chat-profile/fixture.ts", import.meta.url).pathname, formats: ["iife"], name: "fixture", fileName: "fixture" } } })].flat();
const fixture = output[0].code;

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".svg": "image/svg+xml", ".png": "image/png", ".woff2": "font/woff2" };
for (const b of builds) {
  const server = createServer(async (req, res) => {
    const path = normalize(new URL(req.url, "http://x").pathname);
    try {
      const body = await readFile(join(b.dir, path === "/" ? "index.html" : path));
      res.writeHead(200, { "content-type": TYPES[extname(path === "/" ? ".html" : path)] ?? (path === "/" ? "text/html" : "application/octet-stream") }).end(body);
    } catch { res.writeHead(404).end(); }
  });
  await new Promise(ready => server.listen(0, "127.0.0.1", ready));
  b.server = server;
  b.url = `http://127.0.0.1:${server.address().port}/`;
}

const quantile = (list, q) => { const s = [...list].sort((a, b) => a - b); return s.length ? s[Math.min(s.length - 1, Math.ceil(q * s.length) - 1)] : NaN; };
const results = new Map(); // view chat part metric -> build -> samples
function record(where, build, metrics) {
  for (const [metric, value] of Object.entries(metrics)) {
    const key = `${where} | ${metric}`;
    if (!results.has(key)) results.set(key, {});
    (results.get(key)[build] ??= []).push(...[value].flat());
  }
}

async function run(browser, b, viewName, chat, phase, measured) {
  const view = VIEWS[viewName], thread = chat === "project" ? "c1" : "t2";
  const { transport, ...options } = view;
  const context = await browser.newContext(options);
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  await page.addInitScript(p => { window.__profile = p; }, { transport, items: Number(o.items), reply: o.reply });
  await page.addInitScript(fixture);
  const cdp = await context.newCDPSession(page);
  await cdp.send("Performance.enable");
  if (Number(o.throttle) > 1) await cdp.send("Emulation.setCPUThrottlingRate", { rate: Number(o.throttle) });
  const metrics = async () => Object.fromEntries((await cdp.send("Performance.getMetrics")).metrics.map(m => [m.name, m.value]));
  const phone = viewName === "phone";
  const nav = async name => {
    if (phone && !await page.evaluate(() => document.querySelector(".shell").classList.contains("nav-open"))) await page.getByRole("button", { name: "Menu", exact: true }).click();
    if (name === "worker") await page.locator(".sidebar .thr", { hasText: "Write save-system docs" }).click();
    else await page.locator(".sidebar button.chat").click();
  };
  const at = part => `${phase} ${viewName} ${chat} ${part}`;
  const save = (part, metrics) => { if (measured) record(at(part), b.name, metrics); };
  /** Run one part and collect what it cost the page's main thread. */
  async function measure(part, action) {
    const before = await metrics();
    await page.evaluate(() => bench.begin());
    const value = await action();
    const s = await page.evaluate(() => bench.end());
    const after = await metrics();
    const spent = name => (after[name] - before[name]) * 1000;
    save(part, { "main thread total ms": spent("TaskDuration"), "script ms": spent("ScriptDuration"), "style+layout ms": spent("LayoutDuration") + spent("RecalcStyleDuration"),
      "long tasks per run": s.long.length, "long task ms": s.long, "event handling ms": s.sync, "frame gap ms": s.frames,
      "input delay ms": s.inputs.map(i => i.delay), "input to paint ms": s.inputs.map(i => i.paint) });
    return value;
  }
  /** Stream a reply. The page checks that the finished one shows what was sent and what was streamed. */
  const stream = (chars, how = {}) => page.evaluate(([id, n, how]) => bench.stream(id, n, how), [thread, chars, how]);
  const live = () => page.evaluate(id => bench.settled(() => bench.liveReply(id), "the live reply"), thread);
  const away = chat === "project" ? "worker" : "chat", back = chat === "project" ? "chat" : "worker";
  await page.goto(b.url);
  await page.waitForSelector(".sidebar .project", { state: "attached" });
  // From the click to the frame that shows the chat. The stand-in answers each read after 150 ms.
  const visit = name => page.evaluate(async name => {
    const [button, row] = { project: [".sidebar .project", "c1-"], chat: [".sidebar button.chat", "c1-"], worker: ['.sidebar .thr[title^="T2 "]', "t2-"], pane: [".wrow", "t2-"] }[name];
    const target = [...document.querySelectorAll(button)].find(x => name !== "pane" || x.textContent.includes("Write save-system docs"));
    const start = performance.now();
    target.click();
    await bench.settled(() => document.querySelector(`[data-item^="${row}"]`), name);
    await new Promise(done => requestAnimationFrame(() => setTimeout(done)));
    return performance.now() - start;
  }, name);
  await page.waitForTimeout(400); // Let the page finish starting.
  if (phase === "cold") {
    // The side pane opens a worker directly. Through the project, its chat would be loaded and drawn first.
    const pane = () => page.evaluate(() => document.querySelector('.topbar [aria-label="Side pane"]').click());
    const covered = chat === "worker" && phone;
    if (covered) await pane();
    if (chat === "worker") await page.waitForSelector(".wrow");
    await page.evaluate(() => bench.untouched());
    save("opening", { "first visit ms": await visit(chat === "worker" ? "pane" : "project") });
    if (covered) await pane();
  } else {
    await visit("project");
    const later = [];
    for (let k = 0; k < 5; k++) {
      const to = k % 2 ? "chat" : "worker", ms = await visit(to);
      if (k > 0 && (to === "chat") === (chat === "project")) later.push(ms);
      await page.waitForTimeout(250); // Let its background check finish.
    }
    save("opening", { "later visit ms": later });
    if (chat === "project") await visit("chat");
    await stream(1500); // First use of every code path.
    await page.waitForTimeout(300);
  }
  const start = await page.evaluate(() => new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(bench.scroller().scrollHeight)))));
  if (start < 1000) throw Error("The chat did not open");
  const input = page.locator(chat === "project" ? ".chat textarea" : ".thread textarea");
  /** Turn a real mouse wheel upwards from the newest message, one notch per frame or so. */
  async function wheel(part, chars = 0) {
    const box = await page.locator(".scroll").first().boundingBox();
    await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    const from = await page.evaluate(() => { const s = bench.scroller(); s.dispatchEvent(new Event("latest")); return s.scrollTop; });
    await measure(part, async () => {
      let writing = !!chars;
      const reply = chars && stream(chars).finally(() => { writing = false; });
      for (let k = 0; k < 60 || writing; k++) { await page.mouse.wheel(0, -120); await page.waitForTimeout(10); }
      await page.waitForTimeout(100);
      await reply;
    });
    const to = await page.evaluate(() => bench.scroller().scrollTop);
    if (from - to < 3000) throw Error(`The wheel moved the chat only ${from - to} px`);
    save(part, { "distance px": from - to });
    await page.evaluate(() => bench.scroller().dispatchEvent(new Event("latest")));
  }

  if (o.cpuprofile && measured) { await cdp.send("Profiler.enable"); await cdp.send("Profiler.start"); }
  if (has("scroll")) await wheel("scrolling back");
  if (has("stream")) {
    await input.focus();
    const result = await measure("reply streaming", async () => {
      let streaming = true;
      const reply = stream(Number(o.chars)).finally(() => { streaming = false; });
      const text = "typing while the reply arrives ";
      let typed = "";
      for (let k = 0; streaming; k++) { typed += text[k % text.length]; await page.keyboard.type(text[k % text.length]); await page.waitForTimeout(90); }
      const r = await reply;
      const got = await input.inputValue();
      if (got !== typed) throw Error(`The draft lost text: ${got.length} of ${typed.length}`);
      return r;
    });
    save("reply streaming", { "reply duration ms": result.ms });
    await input.fill("");
  }
  if (has("scroll")) await wheel("scrolling back during a reply", Number(o.chars) / 2);
  if (has("tools")) await measure("tool runs", () => page.evaluate(id => bench.tools(id, 60), thread));
  if (has("notes")) await measure("notifications", () => page.evaluate(id => bench.notes(id, 60), thread));
  if (has("older")) {
    const loads = [];
    await measure("loading older history", async () => {
      for (let k = 0; k < 5; k++) loads.push(await page.evaluate(async () => {
        const s = bench.scroller();
        const older = () => [...s.querySelectorAll("button")].find(x => x.textContent === "Load older messages" && !x.disabled);
        await bench.settled(older, "the older messages button");
        s.dispatchEvent(new WheelEvent("wheel", { deltaY: -1 }));
        s.scrollTop = 0;
        await new Promise(requestAnimationFrame);
        const first = s.querySelector(".user, .assistant, .note"), y = first.getBoundingClientRect().top, shown = s.textContent;
        const start = performance.now();
        older().click();
        await bench.settled(() => s.textContent !== shown, "older messages");
        await new Promise(done => requestAnimationFrame(() => setTimeout(done)));
        const ms = performance.now() - start;
        const now = first.getBoundingClientRect().top;
        if (Math.abs(now - y) > 1.5) throw Error("Older messages moved the row being read by " + (now - y));
        return ms;
      }));
    });
    save("loading older history", { "click to shown ms": loads });
    await wheel("scrolling back in expanded history");
    await measure("streaming in expanded history", () => stream(3000));
    // From the oldest loaded message, the way the button does it, until the frame that shows the newest.
    const jumps = await measure("return to newest", () => page.evaluate(async () => {
      const s = bench.scroller(), list = [];
      for (let k = 0; k < 10; k++) {
        s.dispatchEvent(new WheelEvent("wheel", { deltaY: -1 }));
        s.scrollTop = 0;
        for (let f = 0; f < 6; f++) await new Promise(requestAnimationFrame);
        if (s.scrollTop > 1) throw Error("Did not stay at the oldest loaded message");
        const start = performance.now();
        s.dispatchEvent(new Event("latest"));
        await new Promise(done => requestAnimationFrame(() => setTimeout(done)));
        list.push(performance.now() - start);
        if (s.scrollHeight - s.clientHeight - s.scrollTop > 1) throw Error("Did not return to the newest message");
      }
      return list;
    }));
    save("return to newest", { "jump to shown ms": jumps });
  }
  if (has("switch")) {
    // Leave and come back while a reply is still being written. Its end waits until the intended chat shows it again.
    const returns = [];
    await measure("switching mid-reply", async () => {
      let ended = false;
      const reply = stream(o.reply === "workers" ? 16000 : 9000, { held: 400 }).finally(() => { ended = true; });
      reply.catch(() => {}); // Reported below.
      await live();
      for (let k = 0; k < 3; k++) {
        await nav(away);
        await page.waitForFunction(id => !bench.liveReply(id), thread);
        await page.waitForTimeout(150);
        // From the click to the frame that shows the reply again, which draws all of it at once.
        returns.push(await page.evaluate(async ([button, id]) => {
          const start = performance.now();
          document.querySelector(button).click();
          await bench.settled(() => bench.liveReply(id), "the live reply");
          await new Promise(done => requestAnimationFrame(() => setTimeout(done)));
          return performance.now() - start;
        }, [chat === "project" ? ".sidebar button.chat" : '.sidebar .thr[title^="T2 "]', thread]));
        await page.waitForTimeout(150);
        if (ended) { await reply; throw Error("The reply ended while switching"); }
      }
      await page.waitForFunction(() => bench.held());
      await page.evaluate(() => bench.finish());
      await reply;
    });
    save("switching mid-reply", { "return to live reply ms": returns });
  }
  if (has("offscreen")) {
    // The end of the reply and the finished message arrive while another chat is open.
    await measure("finishing offscreen", async () => {
      const reply = stream(9000, { held: 400, offscreen: true });
      reply.catch(() => {});
      await live();
      await page.waitForFunction(() => bench.held());
      await nav(away);
      await page.waitForFunction(id => !bench.liveReply(id), thread);
      await page.evaluate(() => bench.finish());
      const { message_id, text } = await reply;
      await nav(back);
      await page.evaluate(([id, message, text]) => bench.finished(id, message, text), [thread, message_id, text]);
    });
  }
  if (o.cpuprofile && measured) {
    const { profile } = await cdp.send("Profiler.stop");
    writeFileSync(o.cpuprofile, JSON.stringify(profile));
    const self = new Map(), names = new Map(profile.nodes.map(n => [n.id, `${n.callFrame.functionName || "(anonymous)"} ${n.callFrame.url.split("/").pop()}:${n.callFrame.lineNumber + 1}`]));
    profile.samples.forEach((id, i) => self.set(names.get(id), (self.get(names.get(id)) ?? 0) + profile.timeDeltas[i] / 1000));
    console.log(`${b.name} ${viewName} ${chat}: self time, ms`);
    for (const [name, ms] of [...self].filter(([n]) => !n.startsWith("(idle)")).sort((x, y) => y[1] - x[1]).slice(0, 25)) console.log(ms.toFixed(0).padStart(7), name);
  }
  await page.waitForTimeout(300);
  for (let k = 0; k < 2; k++) await cdp.send("HeapProfiler.collectGarbage");
  const end = await metrics();
  save("after everything", { "retained JS heap MB": end.JSHeapUsedSize / 1e6, "DOM nodes": end.Nodes, "event listeners": end.JSEventListeners });
  const errors = await page.evaluate(() => bench.errors);
  if (errors.length) throw Error("Page errors: " + errors.join("; "));
  await context.close();
}

const browser = await chromium.launch();
const started = Date.now();
try {
  // One discarded run per build warms up the browser and the file cache. Builds alternate, and swap who goes first.
  if (!o.cpuprofile) for (const b of builds) await run(browser, b, views[0], chats[0], "warm", false);
  for (let trial = 0; trial < Number(o.trials); trial++) for (const view of views) for (const chat of chats) for (const phase of phases) {
    for (const b of trial % 2 ? [...builds].reverse() : builds) await run(browser, b, view, chat, phase, true);
  }
} finally {
  await browser.close();
  for (const b of builds) b.server.close();
}
console.log(`Chromium ${browser.version()}, Node ${process.version}, ${cpus().length} × ${cpus()[0].model}, throttle ${o.throttle}×, ${o.reply} reply of ${o.chars} characters, ${o.trials} trials, ${Math.round((Date.now() - started) / 1000)} s`);
for (const [key, by] of results) {
  if (!Object.values(by).flat().length) continue;
  console.log(key.padEnd(66), builds.map(b => { const s = by[b.name] ?? []; return `${b.name}: n=${s.length} p50=${quantile(s, 0.5)?.toFixed(1)} p95=${quantile(s, 0.95)?.toFixed(1)} max=${quantile(s, 1)?.toFixed(1)}`; }).join("   "));
}
if (o.json) writeFileSync(o.json, JSON.stringify(Object.fromEntries(results)));
