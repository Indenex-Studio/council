// How long things take in the real page, for comparing two builds on the same computer in the same run.
// The numbers are not a pass mark by themselves: another computer, or the same one busy, gives others.
// Page time runs normally here and nothing but the app and its backend is attached to the page.
import { Backend } from "./backend.mjs";
import { generate, marker } from "./data.mjs";
import { surface } from "./surface.mjs";
import { open } from "./window.mjs";

const KEYS = "the quick brown fox jumps over it";

/** In the page: stamps the frame after something first shows, so times end at what a person sees. */
function timing() {
  const painted = () => new Promise(done => requestAnimationFrame(() => {
    const c = new MessageChannel();
    c.port1.onmessage = () => { c.port1.close(); done(performance.now()); };
    c.port2.postMessage(0);
  }));
  const when = test => new Promise(done => {
    if (test()) return done(painted());
    const o = new MutationObserver(() => { if (test()) { o.disconnect(); done(painted()); } });
    o.observe(document, { childList: true, subtree: true, characterData: true, attributes: true });
  });
  const t = window.__timing = { long: [], painted, when };
  new PerformanceObserver(l => t.long.push(...l.getEntries().map(e => e.duration))).observe({ type: "longtask", buffered: true });
  // Navigation start is zero, so this is the time from asking for the page to a usable project list.
  t.ready = when(() => document.querySelector('nav [title*="‹p0›"]'));
}

const median = list => {
  const s = [...list].sort((a, b) => a - b), m = s.length >> 1;
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};
const high = list => [...list].sort((a, b) => a - b)[Math.ceil(list.length * 0.95) - 1];

async function once(browser, site) {
  const out = {};
  const backend = new Backend(generate({ now: Date.now() }));
  const w = await open(browser, site, backend, { clock: false, before: timing });
  try {
    const { page } = w, s = surface(w);
    const weigh = () => page.evaluate(() => performance.getEntriesByType("resource").concat(performance.getEntriesByType("navigation")).reduce((n, e) => n + e.transferSize, 0));
    out["start, cold (ms)"] = await page.evaluate(() => window.__timing.ready);
    await w.settle();
    out["start, cold (KB downloaded)"] = await weigh() / 1024;
    // The first reload fills the browser's compiled-code cache; the second is what every later start is like.
    for (let n = 0; n < 2; n++) {
      await page.reload();
      out["start, warm (ms)"] = await page.evaluate(() => window.__timing.ready);
      await w.settle();
    }
    const calls = backend.mark();

    const show = async id => {
      // Armed before the click, and started by it.
      await page.evaluate(m => {
        const from = new Promise(done => addEventListener("click", e => done(e.timeStamp), { capture: true, once: true }));
        window.__shown = from.then(async at => await window.__timing.when(() => [...document.querySelectorAll("main [data-item]")].some(e => e.textContent.includes(m))) - at);
      }, marker(id));
      await s.project(id);
      const ms = await page.evaluate(() => window.__shown);
      await w.settle();
      return ms;
    };
    out["open a project, cold (ms)"] = median([await show("p0"), await show("p1")]);
    out["open a project, warm (ms)"] = median([await show("p0"), await show("p1"), await show("p0")]);
    out["open a project with 300 workers (ms)"] = await show("p4");
    await show("p0");

    const type = async () => {
      await s.composer.fill("");
      await s.composer.focus();
      await page.evaluate(() => {
        window.__keys = [];
        window.__key = e => window.__keys.push(window.__timing.painted().then(at => at - e.timeStamp));
        addEventListener("keydown", window.__key, true);
      });
      // One letter at a time, each after the last one is on screen, so a slow one doesn't hide in a queue.
      for (const key of KEYS) {
        await page.keyboard.press(key === " " ? "Space" : key);
        await page.evaluate(() => window.__keys.at(-1));
      }
      const all = await page.evaluate(async () => { removeEventListener("keydown", window.__key, true); return Promise.all(window.__keys); });
      if (all.length !== KEYS.length || await s.composer.inputValue() !== KEYS) throw new Error("Typing didn't land in the message box");
      return all;
    };
    const quiet = await type();
    out["type a letter (ms)"] = median(quiet);
    out["type a letter, slowest 5% (ms)"] = high(quiet);

    // One piece of text per frame until told to stop: the same load on any build that keeps up.
    const thread = backend.thread("p0-c");
    await page.evaluate(({ generation, project_id, account_id, kind }) => {
      window.__long = window.__timing.long.length;
      window.__streaming = true;
      let n = 0;
      const more = () => {
        if (!window.__streaming) return;
        window.__probe.emit("thread-event", { kind: "delta", generation, project_id, account_id, thread_kind: kind, thread_id: "p0-c", turn_id: "t", message_id: "m", text: ++n % 40 ? ` word${n}` : `\n\n**Part ${n}** ` });
        requestAnimationFrame(more);
      };
      more();
    }, thread);
    const busy = await type();
    await page.evaluate(() => (window.__streaming = false));
    out["type a letter while a reply streams (ms)"] = median(busy);
    out["type a letter while a reply streams, slowest 5% (ms)"] = high(busy);

    await page.evaluate(() => {
      const box = document.querySelector("main [data-item]").parentElement, r = box.getBoundingClientRect();
      window.__frames = []; window.__scrolling = true;
      let last = performance.now();
      const frame = () => { const now = performance.now(); window.__frames.push(now - last); last = now; if (window.__scrolling) requestAnimationFrame(frame); };
      requestAnimationFrame(frame);
      return [r.left + r.width / 2, r.top + r.height / 2];
    }).then(at => page.mouse.move(...at));
    for (let n = 0; n < 30; n++) await page.mouse.wheel(0, n < 20 ? -240 : 240);
    const frames = await page.evaluate(() => { window.__scrolling = false; return window.__frames.slice(1); });
    out["scroll, slowest 5% of frames (ms)"] = high(frames);
    out["long tasks in the session (ms)"] = await page.evaluate(() => window.__timing.long.reduce((a, b) => a + b, 0));
    await w.settle();
    out["elements in the page"] = await page.evaluate(() => document.querySelectorAll("*").length);
    out["reads after starting"] = backend.since(calls).length;
    out["KB read after starting"] = backend.since(calls).reduce((n, c) => n + c.bytes, 0) / 1024;
    const { outside, errors } = await w.trouble();
    const acts = backend.actsSince(0);
    if (outside.length || errors.some(e => !e.includes("font-src data")) || acts.length) throw new Error("The measured page misbehaved: " + JSON.stringify({ outside, errors, acts }));
  } finally {
    await w.close();
  }
  return out;
}

/** { build: { metric: [one number per run] } }. Builds take turns, and swap who goes first, so a busy spell hits both. */
export async function measure(browser, sites, runs) {
  const names = Object.keys(sites);
  const samples = Object.fromEntries(names.map(n => [n, {}]));
  for (let run = -1; run < runs; run++) for (const name of run % 2 ? names : [...names].reverse()) {
    const one = await once(browser, sites[name]);
    // The first round only warms the browser up.
    if (run >= 0) for (const [metric, value] of Object.entries(one)) (samples[name][metric] ??= []).push(value);
  }
  return samples;
}

/** Slower only if it lost nearly every paired run, and by more than anyone would call noise. */
export function judge(before, after) {
  const n = Math.min(before.length, after.length);
  const lost = after.filter((v, i) => i < n && v > before[i]).length, won = after.filter((v, i) => i < n && v < before[i]).length;
  const a = median(before), change = median(after) - a, matters = Math.max(a * 0.1, 4);
  if (n < 8) return "too few runs";
  if (lost >= n * 0.9 && change > matters) return "SLOWER";
  if (won >= n * 0.9 && -change > matters) return "faster";
  return "same";
}

export function table({ samples, runs }) {
  const names = Object.keys(samples), [first, second] = names;
  const cell = list => `${median(list).toFixed(1)} (${Math.min(...list).toFixed(1)}–${Math.max(...list).toFixed(1)})`;
  const rows = Object.keys(samples[first]).map(m => [m, ...names.map(n => cell(samples[n][m])), ...(second ? [judge(samples[first][m], samples[second][m])] : [])]);
  return { slower: rows.filter(r => r.at(-1) === "SLOWER").map(r => r[0]),
    text: [`Median (lowest–highest) of ${runs} runs\n`, `| | ${names.join(" | ")} |${second ? " |" : ""}`, `|---|${names.map(() => "---|").join("")}${second ? "---|" : ""}`, ...rows.map(r => `| ${r.join(" | ")} |`)].join("\n") };
}
