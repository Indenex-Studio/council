// What must stay true, whatever the interface looks like. Each scenario opens the app on fresh generated
// data, does what a person would, and reports named checks. Names are the contract: baseline.json records
// how each one stands on production, and run.mjs compares by name.
import { Backend } from "./backend.mjs";
import { generate, marker } from "./data.mjs";
import { open } from "./window.mjs";
import { reading, surface, wheel } from "./surface.mjs";

const PHONE = { remote: true, width: 390, height: 844, touch: true };
const chatOf = id => (cmd, args) => cmd === "project_chat" && args.projectId === id;
const threadOf = id => (cmd, args) => cmd === "thread_get" && args.id === id;
const times = (text, part) => text.split(part).length - 1;

/** A scenario's window plus its notebook. */
async function start(t, options = {}) {
  const w = await open(t.browser, t.site, new Backend(generate()), { before: t.before, ...options });
  t.windows.push(w);
  return Object.assign(w, surface(w), {
    /** Do one thing, let a second of page time pass, and note what it read. */
    async step(name, action, ms = 1000) {
      const mark = w.backend.mark();
      await action();
      await w.advance(ms);
      t.reads[name] = w.backend.counts(mark);
      return t.reads[name];
    },
    text: () => w.main.innerText(),
    draft: () => surface(w).composer.inputValue(),
    async quiet(name, mark = 0) {
      const acts = w.backend.actsSince(mark).map(c => `${c.cmd} (${c.class})`);
      const { outside, leaks, errors } = await w.trouble();
      t.check(`${name}: starts, approves and changes nothing`, !acts.length, acts);
      t.check(`${name}: reaches nothing outside Council`, !outside.length, outside);
      t.check(`${name}: never mixes two projects`, !leaks.length, leaks);
      // A bundled font the policy blocks is one fault, reported once by the tour rather than everywhere.
      const font = "blocked by policy: font-src data", blocked = errors.filter(e => e.startsWith("blocked by policy") && e !== font);
      t.check(`${name}: asks for nothing the content policy blocks`, !blocked.length, blocked);
      t.check(`${name}: no errors`, !errors.some(e => e !== font && !blocked.includes(e)), errors.filter(e => e !== font && !blocked.includes(e)));
      return { fonts: !errors.includes(font) };
    },
  });
}

// ---- looking around ------------------------------------------------------------------------------

async function tour(t, options) {
  const w = await start(t, options);
  t.reads["start"] = w.backend.counts(0);
  for (const [name, go] of [
    ["index", w.index], ["ask", w.ask], ["all artifacts", () => w.place("Artifacts")], ["check setup", () => w.place("Check setup")],
    ["settings", () => w.place("Settings")], ["new project", w.newProject], ["project chat", () => w.project("p0")],
    ["new thread", w.newThread], ["board", () => w.section("Board")], ["orchestration", () => w.section("Orchestration")],
    ["parking lot", () => w.section("Parking lot")], ["knowledge", () => w.section("Knowledge")], ["visuals", () => w.section("Visuals")],
    ["files", () => w.section("Files")], ["project artifacts", () => w.section("Artifacts")], ["project settings", () => w.section("Settings")],
    ["group chat", w.group], ["worker", () => w.worker(1)], ["worker changes", () => w.tab("Changes").click()],
    ["project chat again", () => w.project("p0")],
  ]) await w.step(name, go);
  const { fonts } = await w.quiet("visiting every view");
  t.check("every bundled font is allowed by the content policy", fonts);
}

async function idle(t, refreshing) {
  const w = await start(t);
  const hide = hidden => w.page.evaluate(h => {
    Object.defineProperty(document, "hidden", { configurable: true, get: () => h });
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => h ? "hidden" : "visible" });
    document.dispatchEvent(new Event("visibilitychange"));
  }, hidden);
  const during = async (name, ms) => {
    const mark = w.backend.mark();
    await w.advance(ms, 5000);
    return t.reads[name] = w.backend.counts(mark);
  };
  const none = reads => !Object.keys(reads).length;
  await w.project("p0");
  for (const [view, ms] of refreshing ? [["Orchestration", 60_000], ["Board", 600_000]] : []) {
    await w.section(view);
    await w.advance(1000);
    await during(`${view} open for ${ms / 60_000} min`, ms);
    await hide(true);
    await w.settle();
    const hidden = await during(`${view} open for ${ms / 60_000} min in a hidden window`, ms);
    t.check(`${view} stops reading while the window is hidden`, none(hidden), hidden);
    await hide(false);
    await w.settle();
  }
  if (!refreshing) for (const view of ["Orchestration", "Board"]) await w.step(view, () => w.section(view));
  for (const [name, go] of refreshing ? [] : [["project chat", () => w.project("p0")], ["worker", () => w.worker(1)], ["check setup", () => w.place("Check setup")], ["ask", w.ask]]) {
    await go();
    await w.advance(1000);
    const left = await during(`${name} left alone for 10 min`, 600_000);
    t.check(`${name} reads nothing while left alone, after leaving views that refresh`, none(left), left);
  }
  await w.quiet("leaving the app alone");
}

// ---- switching -----------------------------------------------------------------------------------

async function switchProjects(t, options) {
  const w = await start(t, options);
  const b = w.backend;
  await w.project("p0");
  await w.advance(1000);
  await b.delta("p0-c", "m1", `Streaming ${marker("p0")} one.`);
  await w.composer.fill(`Unsent ${marker("p0")}`);
  await wheel(w, -1500);
  const before = await reading(w);
  t.check("a reader can scroll up while a reply streams", before && !before.end, before);

  const holds = ["p0", "p1", "p2"].map(id => b.hold(chatOf(id)));
  const mark = b.mark();
  for (const [n, id] of ["p1", "p0", "p2", "p1", "p0"].entries()) {
    await w.project(id);
    await w.settle();
    await b.delta("p0-c", "m1", ` part${n}.`);
    await b.delta("p1-c", "m2", ` Other ${marker("p1")} part${n}.`);
  }
  t.reads["five switches before any answer"] = b.counts(mark);
  t.check("the draft is back before its history answers", await w.draft() === `Unsent ${marker("p0")}`, await w.draft());
  // Answers arrive in an order nobody clicked: the other projects last.
  for (const h of [holds[0], holds[2], holds[1]]) {
    h.end();
    await w.settle();
  }
  await w.advance(1000);
  const text = await w.text();
  t.check("the last project clicked is the one shown", text.includes(marker("p0")) && !text.includes(marker("p1")), text.slice(0, 200));
  const after = await reading(w);
  t.check("the reader's place is kept across switches", after?.item === before.item && Math.abs(after.offset - before.offset) <= 1, { before, after });
  t.check("the streaming reply is whole after switching", [0, 1, 2, 3, 4].every(n => times(text, `part${n}.`) === 1) && times(text, "one.") === 1,
    text.slice(-300));

  await w.project("p1");
  await w.advance(1000);
  t.check("another project has its own draft", await w.draft() === "", await w.draft());
  await w.composer.fill(`Second ${marker("p1")}`);
  // The first project's reply finishes while nobody is looking at it.
  await b.item("p0-c", { id: "m1", kind: "assistant", text: `Finished ${marker("p0")} while away.` });
  await b.status("p0-c", "idle", "turn-m1");
  await w.advance(1000);
  t.check("a reply finishing elsewhere stays elsewhere", !(await w.text()).includes("while away"));
  await w.project("p0");
  await w.advance(1000);
  const done = await w.text();
  t.check("a reply that finished elsewhere shows once, without its stream", times(done, "while away.") === 1 && !done.includes("part0."), done.slice(-300));
  t.check("the first draft survives the round trip", await w.draft() === `Unsent ${marker("p0")}`, await w.draft());
  await w.project("p1");
  await w.advance(1000);
  t.check("the second draft survives the round trip", await w.draft() === `Second ${marker("p1")}`, await w.draft());
  await w.quiet("switching projects");
}

async function switchWorkers(t) {
  const w = await start(t);
  const b = w.backend;
  await w.project("p0");
  await w.worker(1);
  await w.advance(1000);
  await w.composer.fill(`Unsent worker ${marker("p0")}`);
  await wheel(w, -1200);
  const before = await reading(w);
  const holds = ["p0-w1", "p1-w1"].map(id => b.hold(threadOf(id)));
  await w.project("p1");
  await w.worker(1);
  await w.settle();
  await b.delta("p0-w1", "w1", `Worker ${marker("p0")} text.`);
  await w.project("p0");
  await w.worker(1);
  await w.settle();
  holds[0].end();
  await w.settle();
  holds[1].end();
  await w.advance(1000);
  const after = await reading(w);
  const text = await w.text();
  t.check("a worker's draft survives switching projects", await w.draft() === `Unsent worker ${marker("p0")}`, await w.draft());
  t.check("a worker's reading place is kept", before && after?.item === before.item && Math.abs(after.offset - before.offset) <= 1, { before, after });
  t.check("a worker's late answer never replaces the open worker", text.includes(marker("p0")) && !text.includes(marker("p1")));
  t.check("a worker's stream started offscreen is there on return", times(text, `Worker ${marker("p0")} text.`) === 1, text.slice(-200));
  await w.quiet("switching workers");
}

// ---- connection ----------------------------------------------------------------------------------

async function reconnect(t, options) {
  const w = await start(t, { remote: true, ...options });
  const b = w.backend;
  await w.project("p0");
  await w.advance(1000);
  await b.delta("p0-c", "m1", `Streaming ${marker("p0")} before the gap.`);
  await w.composer.fill(`Unsent ${marker("p0")}`);
  await wheel(w, -1500);
  const before = await reading(w);
  await w.page.evaluate(() => (window.__sameDocument = true));

  const cut = async () => {
    t.site.refuse = true;
    t.site.drop();
    await w.page.waitForFunction(() => window.__probe.down, null, { polling: 5 });
  };
  await cut();
  await w.settle();
  if (options?.width < 760) t.check("a phone says it is offline", await w.page.getByText("Offline", { exact: true }).isVisible());
  // The reply finishes during the gap. Nobody tells the page.
  await b.item("p0-c", { id: "m1", kind: "assistant", text: `Finished ${marker("p0")} during the gap.` });
  await b.status("p0-c", "idle", "turn-m1");
  const mark = b.mark();
  t.site.refuse = false;
  await t.site.connected();
  await w.page.waitForFunction(() => !window.__probe.down, null, { polling: 5 });
  await w.advance(1000);
  t.reads["after a short gap"] = b.counts(mark);
  const text = await w.text();
  t.check("a reply missed during a short gap appears once", times(text, "during the gap.") === 1 && !text.includes("before the gap."), text.slice(-300));
  t.check("a short gap keeps the page", await w.page.evaluate(() => window.__sameDocument === true));
  t.check("a short gap keeps the draft", await w.draft() === `Unsent ${marker("p0")}`, await w.draft());
  const after = await reading(w);
  t.check("a short gap keeps the reader's place", after?.item === before.item && Math.abs(after.offset - before.offset) <= 1, { before, after });

  await cut();
  await w.page.clock.runFor(30_000);
  const loaded = w.page.waitForEvent("load");
  t.site.refuse = false;
  await loaded;
  await w.nav.waitFor({ state: "attached" });
  await w.advance(1000);
  t.check("a long gap comes back to the same project", (await w.text()).includes(marker("p0")), (await w.text()).slice(0, 120));
  t.check("a long gap keeps the draft", await w.composer.isVisible() && await w.draft() === `Unsent ${marker("p0")}`);

  await cut();
  t.site.paired = false;
  t.site.refuse = false;
  await w.page.waitForFunction(() => window.__probe.closed, null, { polling: 5 });
  await w.advance(6000);
  t.check("a removed device is told to pair and shows no project", await w.page.getByRole("heading", { name: "Pair this device" }).isVisible() && !(await w.page.locator("body").innerText()).includes("‹"));
  await w.quiet("losing the connection");
}

// ---- many workers --------------------------------------------------------------------------------

async function queue(t, options) {
  const w = await start(t, options);
  const b = w.backend;
  await w.step("open a project with 300 workers", () => w.project("p4"));
  if (!options) {
    const last = w.aside.getByText("T300", { exact: true });
    const mark = b.mark();
    await w.aside.getByRole("button", { name: /Finished/ }).click();
    await last.scrollIntoViewIfNeeded();
    await w.advance(1000);
    t.check("the last of 300 workers can be reached", await last.isVisible());
    t.check("scrolling the worker list reads nothing", b.mark() === mark, b.counts(mark));
  }
  const mark = b.mark();
  for (let n = 0; n < 100; n++) await b.status(`p4-w${13 + n}`, "working");
  await w.advance(1000);
  t.reads["100 workers change at once"] = b.counts(mark);
  t.check("100 changes at once share their list reads", (b.counts(mark).workers_list ?? 0) <= 3, b.counts(mark));
  t.check("the message box still works beside 300 workers", await w.composer.isEditable());
  await w.quiet("a long queue");
}

// ---- permission and revisions --------------------------------------------------------------------

async function approvals(t) {
  const w = await start(t);
  const b = w.backend;
  await w.project("p4");
  await w.advance(1000);
  for (const n of [1, 2, 1]) {
    await w.worker(n);
    await w.advance(1000);
  }
  t.check("an open request offers Approve", await w.approve.count() === 1);
  await w.project("p4");
  await w.advance(1000);
  const hold = b.hold(threadOf("p4-w1"));
  await w.worker(1);
  await w.settle();
  t.check("a remembered request offers nothing until it is checked again", (await w.text()).includes(marker("p4")) && await w.approve.count() === 0);
  hold.end();
  await w.advance(1000);
  t.check("it offers Approve again once checked", await w.approve.count() === 1);
  await w.quiet("reading requests");

  const mark = b.mark();
  await w.approve.click();
  await w.advance(1000);
  const sent = b.actsSince(mark).map(c => [c.cmd, c.args]);
  t.check("Approve answers that one request, once", JSON.stringify(sent) === JSON.stringify([["thread_answer", { id: "p4-w1", itemId: "p4-w1-ask", allow: true, remember: false }]]), sent);

  await w.project("p1");
  await w.worker(2);
  await w.advance(1000);
  const text = await w.text();
  for (const [status, commit] of [["failed", "aaaa1111"], ["stale", "bbbb2222"], ["passed", "cccc3333"]]) {
    t.check(`a ${status} review names its result and commit`, new RegExp(`${status} at\\s+${commit}`).test(text), text.slice(-400));
  }
}

// ---- keyboard ------------------------------------------------------------------------------------

async function keyboard(t, options) {
  const w = await start(t, options);
  const { page } = w;
  await w.project("p0");
  await w.advance(1000);
  await page.evaluate(() => document.activeElement?.blur());
  const stops = [];
  for (let n = 0; n < 200; n++) {
    await page.keyboard.press("Tab");
    await w.settle();
    const stop = await page.evaluate(() => {
      const el = document.activeElement;
      if (!el || el === document.body) return null;
      if (el.dataset.stop) return { again: true };
      el.dataset.stop = "1";
      const look = () => { const s = getComputedStyle(el); return [s.outlineStyle === "none" ? "" : s.outlineWidth + s.outlineColor, s.boxShadow, s.borderColor, s.backgroundColor, s.opacity].join(); };
      const r = el.getBoundingClientRect();
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      const seen = r.width > 0 && r.height > 0 && x >= 0 && y >= 0 && x <= innerWidth && y <= innerHeight && el.checkVisibility({ opacityProperty: true, visibilityProperty: true });
      const focused = look();
      el.blur();
      const plain = look();
      el.focus({ focusVisible: true });
      const name = el.getAttribute("aria-label") || el.labels?.[0]?.innerText || el.innerText || el.title || el.placeholder || "";
      return { tag: el.tagName.toLowerCase(), name: name.trim().replace(/\s+/g, " ").slice(0, 50), seen, ring: focused !== plain };
    });
    if (!stop || stop.again) break;
    stops.push(stop);
  }
  const bad = test => [...new Set(stops.filter(test).map(s => `${s.tag} "${s.name}"`))];
  t.check("Tab reaches the message box", stops.some(s => s.tag === "textarea" && s.name === "Message"), stops.length);
  t.check("Tab only stops on things that can be seen", !bad(s => !s.seen).length, bad(s => !s.seen));
  t.check("every Tab stop shows its focus", !bad(s => s.seen && !s.ring).length, bad(s => s.seen && !s.ring));
  t.check("every Tab stop has a name", !bad(s => !s.name).length, bad(s => !s.name));

  await w.composer.focus();
  for (const key of ["Control+k", "Meta+k"]) {
    await page.keyboard.press(key);
    await w.settle();
    t.check(`${key} opens search with the cursor in it`, await w.switcher.isVisible() && await page.evaluate(() => document.activeElement?.matches("[role=dialog] input")));
    await page.keyboard.press("Escape");
    await w.settle();
    t.check(`Escape closes search opened with ${key}`, !await w.switcher.isVisible());
    t.check(`${key} and Escape return to the message box`, await w.composer.evaluate(el => el === document.activeElement));
    await w.composer.focus();
  }
  await page.keyboard.type("one");
  await page.keyboard.press("Shift+Enter");
  await page.keyboard.type("two");
  await w.settle();
  t.check("Shift+Enter makes a new line", await w.draft() === "one\ntwo", await w.draft());
  await w.quiet("using the keyboard");
  const mark = w.backend.mark();
  await page.keyboard.press("Enter");
  await w.advance(1000);
  const sent = w.backend.actsSince(mark);
  t.check("Enter sends the message once, to the seats shown", sent.length === 1 && sent[0].cmd === "project_chat_send" && sent[0].args.text === "one\ntwo" &&
    JSON.stringify(sent[0].args.expectedSeats) === '["a1","a2",false]', sent.map(c => [c.cmd, c.args]));
  t.check("a sent message clears the box and shows once", await w.draft() === "" && times(await w.text(), "one\ntwo") <= 1 && (await w.text()).includes("two"));
}

// ---- layout --------------------------------------------------------------------------------------

export const SIZES = {
  "desktop 1400": { width: 1400, height: 900 },
  "desktop 951": { width: 951, height: 700 },
  "desktop 900": { width: 900, height: 600 },
  "desktop at 200% zoom": { width: 700, height: 450, scale: 2 },
  "phone 390": PHONE,
  "phone 320": { ...PHONE, width: 320, height: 640 },
};

async function layout(t, name) {
  const w = await start(t, SIZES[name]);
  for (const [view, go] of [["long titles", () => w.project("p2")],
    ["long titles, set-up tip dismissed", () => w.main.getByRole("button", { name: "Dismiss", exact: true }).click()],
     ["long worker title", () => w.worker(1)], ["unbroken worker title", () => w.worker(2)], ["requests and a question", () => w.project("p4")]]) {
    await go();
    await w.advance(1000);
    const found = await w.page.evaluate(width => {
      const main = document.querySelector("main");
      const scrolls = el => { for (let p = el.parentElement; p && p !== document.body; p = p.parentElement) if (/auto|scroll/.test(getComputedStyle(p).overflowX) && p.scrollWidth > p.clientWidth + 1) return true; return false; };
      const box = main.querySelector('[aria-label="Message"]')?.getBoundingClientRect();
      const rows = main.querySelector("[data-item]")?.parentElement.getBoundingClientRect();
      const edge = main.getBoundingClientRect();
      return {
        sideways: document.documentElement.scrollWidth - width,
        message: box && { left: Math.round(box.left), right: Math.round(width - box.right), below: Math.round(innerHeight - box.bottom), width: Math.round(box.width) },
        reading: rows && Math.round(Math.min(rows.bottom, innerHeight) - Math.max(rows.top, 0)),
        cut: [...main.querySelectorAll("button, select, input, a, h1")].filter(el => {
          const r = el.getBoundingClientRect();
          return r.width && el.checkVisibility({ visibilityProperty: true }) && (r.right > edge.right + 1 || r.left < edge.left - 1) && !scrolls(el);
        }).map(el => `${el.tagName.toLowerCase()} "${(el.getAttribute("aria-label") || el.innerText || "").trim().slice(0, 40)}"`),
      };
      // Not innerWidth: a phone zooms out to fit a page that is too wide, and innerWidth grows with it.
    }, SIZES[name].width);
    const m = found.message;
    t.check(`${view}: the page never scrolls sideways`, found.sideways <= 0, found.sideways);
    t.check(`${view}: the message box is wholly on screen`, !!m && m.left >= 0 && m.right >= 0 && m.below >= 0, m);
    t.check(`${view}: nothing in the middle is cut off at the side`, !found.cut.length, found.cut);
    t.check(`${view}: at least 120px of conversation is readable`, found.reading >= 120, found.reading);
    if (t.shots) await w.page.screenshot({ path: `${t.shots}/${name} ${view}.png`.replaceAll(/[ %]+/g, "-") });
  }
  await w.quiet("looking at each size");
}

// ---- media and preferences -----------------------------------------------------------------------

async function media(t, options) {
  const w = await start(t, options);
  await w.project("p5");
  await w.worker(1);
  await w.advance(1000);
  await w.project("p5");
  await w.step("visuals with missing files", () => w.section("Visuals"));
  const text = await w.text();
  t.check("every shared item is listed, missing or not", [1, 2, 3, 4].every(n => text.includes(`Frame ${n}`)), text.slice(0, 300));
  t.check("a missing image still has its description", await w.main.locator("img").evaluateAll(all => all.length > 0 && all.every(i => i.alt)));
  t.check("video and models are not fetched until opened", !t.site.media.some(id => /[34]$/.test(id)), t.site.media);
  await w.quiet("looking at media");
  await w.main.getByTitle(`Frame 3 ${marker("p5")}`).click();
  await w.settle();
  // The failed load is reported by the browser, not by a page timer.
  const said = await w.page.getByText(/couldn't be played|can't be played|unavailable|missing|TypeError|failed/i).first().waitFor({ timeout: 5000 }).then(() => true, () => false);
  t.check("a missing video says so", said);
  t.check("a missing video can be closed from the keyboard", (await w.page.keyboard.press("Escape"), await w.settle(), await w.page.locator("video").count()) === 0);
}

async function preferences(t) {
  const w = await start(t, { dark: true });
  Object.assign(w.backend.data.settings, { font: "atkinson", text_size: 19, theme: "dark" });
  const look = () => w.page.evaluate(() => { const s = getComputedStyle(document.body); return [s.fontFamily, s.fontSize, s.backgroundColor, s.color].join(" | "); });
  await w.page.reload();
  await w.advance(1000);
  const first = await look();
  await w.project("p0");
  await w.advance(1000);
  const type = await w.main.locator("[data-item] p").first().evaluate(el => { const s = getComputedStyle(el); return s.fontFamily + " " + s.fontSize; });
  t.check("saved type and size are used for messages", /Atkinson.* 19px/.test(type), type);
  t.check("code keeps its own typeface", await w.main.locator("code").first().evaluate(el => /mono/i.test(getComputedStyle(el).fontFamily)));
  const hold = w.backend.hold(cmd => cmd === "settings_get");
  await w.page.reload();
  await w.settle();
  const early = (await look()).split(" | ").slice(2).join();
  t.check("the theme is right before settings answer", early === first.split(" | ").slice(2).join(), { early, first });
  hold.end();
  await w.advance(1000);
  t.check("restarting changes no preference", await look() === first, await look());
  t.check("Everything stays on", w.backend.data.settings.auto_approve === "all");
  await w.quiet("restarting");
}

export const SCENARIOS = {
  "every view on the desktop": t => tour(t),
  "every view on a phone": t => tour(t, PHONE),
  "left alone": t => idle(t, false),
  "hidden window": t => idle(t, true),
  "switch projects midstream": t => switchProjects(t),
  "switch projects midstream on a phone": t => switchProjects(t, PHONE),
  "switch workers midstream": switchWorkers,
  "reconnect": t => reconnect(t, {}),
  "reconnect on a phone": t => reconnect(t, PHONE),
  "300 workers": t => queue(t),
  "300 workers on a phone": t => queue(t, PHONE),
  "requests and reviews": approvals,
  "keyboard": t => keyboard(t),
  "keyboard in a narrow window": t => keyboard(t, { remote: true, width: 390, height: 844 }),
  ...Object.fromEntries(Object.keys(SIZES).map(name => [`layout, ${name}`, t => layout(t, name)])),
  "media on the desktop": t => media(t),
  "media on a phone": t => media(t, PHONE),
  "preferences": preferences,
};
