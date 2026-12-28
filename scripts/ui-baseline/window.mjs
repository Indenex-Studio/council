// Opens Council's built front end in Chromium the two ways people run it: as the desktop window (Tauri's
// IPC, replaced at its documented entry point) and as a paired browser (Council Remote's HTTP and event
// stream). The page itself is the production bundle, served as built.
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { readFile } from "node:fs/promises";
import { readFileSync } from "node:fs";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { acts } from "./commands.mjs";
import { MARKERS, T0 } from "./data.mjs";

export const ROOT = fileURLToPath(new URL("../..", import.meta.url));
/** Playwright is not one of Council's packages. The cloud containers already have it. */
export const launch = executablePath => createRequire(import.meta.url)("playwright").chromium.launch({ executablePath });

const TYPES = { ".html": "text/html", ".js": "text/javascript", ".css": "text/css", ".png": "image/png", ".woff2": "font/woff2", ".woff": "font/woff",
  ".svg": "image/svg+xml", ".webmanifest": "application/manifest+json", ".json": "application/json", ".wasm": "application/wasm" };
const PNG = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkqPhfDwAEAgH/wkXqVQAAAABJRU5ErkJggg==", "base64");

/** The policies the app really ships with, so a slice that needs a looser one fails here too. */
function policies(root) {
  const { csp } = JSON.parse(readFileSync(join(root, "src-tauri/tauri.conf.json"), "utf8")).app.security;
  const remote = readFileSync(join(root, "src-tauri/src/remote/mod.rs"), "utf8").match(/from_static\("(default-src [^"]+)"\)/);
  if (!csp || !remote) throw new Error("Couldn't find the app's content security policies");
  return { desktop: Object.entries(csp).map(([k, v]) => `${k} ${v}`).join("; "), remote: remote[1] };
}

/** Serves one built front end. Attach a backend to answer Council Remote's API. */
export async function serve(dist, root = ROOT) {
  const csp = policies(root);
  const site = { remote: false, backend: null, paired: true, streams: new Set(), joining: [], refuse: false, media: [], sent: [] };
  const server = createServer(async (req, res) => {
    const path = decodeURIComponent(new URL(req.url, "http://x").pathname);
    const send = (status, type, body, headers = {}) => {
      // Bodies only: headers and compression differ between this server and the app's.
      site.sent.push({ path, url: req.url, kind: path.startsWith("/api/") ? "api" : extname(path).slice(1) || "page", status, bytes: Buffer.byteLength(body) });
      res.writeHead(status, { "content-type": type, "content-security-policy": site.remote ? csp.remote : csp.desktop, ...headers });
      res.end(body);
    };
    try {
      if (path.startsWith("/api/")) {
        if (!site.remote) {
          // The desktop window has no such address, so nothing in it should ask.
          await site.backend?.call(`${req.method} ${path}`);
          return send(404, "text/plain", "");
        }
        if (!site.paired) return send(401, "application/json", '{"error":"not_paired"}');
        if (path === "/api/events") {
          if (site.refuse) return req.socket.destroy();
          res.writeHead(200, { "content-type": "text/event-stream", "cache-control": "no-store" });
          // The browser's own retry delay is seconds long; the order of events is the same with a short one.
          res.write("retry: 50\n\n");
          site.streams.add(res);
          for (const wake of site.joining.splice(0)) wake();
          res.on("close", () => site.streams.delete(res));
          return;
        }
        if (path.startsWith("/api/visual/")) {
          const id = path.split("/").pop();
          site.media.push(id);
          const v = site.backend.data.visuals.find(v => v.id === id);
          return v?.state === "ok" ? send(200, v.mime, PNG) : send(404, "text/plain", "");
        }
        if (path.startsWith("/api/invoke/") && req.method === "POST") {
          if (site.refuse) return req.socket.destroy();
          if (req.headers["x-council"] !== "1") return send(403, "text/plain", "Missing x-council header");
          let body = "";
          for await (const chunk of req) body += chunk;
          return send(200, "application/json", JSON.stringify(await site.backend.call(path.slice(12), JSON.parse(body))), { "cache-control": "no-store" });
        }
        // Whoami, uploads and anything new: on the record, and refused.
        await site.backend.call(`${req.method} ${path}`);
        return send(404, "application/json", '{"error":"not in the test server"}');
      }
      const file = normalize(join(dist, path === "/" ? "index.html" : path));
      if (!file.startsWith(normalize(dist))) return send(403, "text/plain", "");
      send(200, TYPES[extname(file)] ?? "application/octet-stream", await readFile(file), { "cache-control": path.startsWith("/assets/") ? "max-age=31536000, immutable" : "no-cache" });
    } catch (e) {
      send(e.code === "ENOENT" ? 404 : 500, "text/plain", "");
    }
  });
  await new Promise(done => server.listen(0, "127.0.0.1", done));
  return Object.assign(site, {
    origin: `http://127.0.0.1:${server.address().port}`,
    /** How many events went out. With no stream open they are lost, as in the app. */
    emit(name, payload) {
      for (const s of site.streams) s.write(`data: ${JSON.stringify({ name, payload })}\n\n`);
      return site.streams.size;
    },
    /** Resolves when a page has its event stream open (again). */
    connected: () => site.streams.size ? Promise.resolve() : new Promise(done => site.joining.push(done)),
    drop() { for (const s of site.streams) s.destroy(); },
    close() { site.drop(); server.closeAllConnections(); return new Promise(done => server.close(done)); },
  });
}

/** Runs before the app: Tauri's IPC, and a record of anything that would reach outside or leak. */
function prepare({ desktop, markers, watch }) {
  // Told to the harness at once: anything kept in the page would be gone after a reload. What a page says while it
  // is being replaced doesn't get through, so it is written down as well, and the next page passes it on.
  const tell = window.__councilSaw, page = `ui-baseline.saw ${performance.timeOrigin} ${Math.random()}`;
  try {
    for (const key of Object.keys(sessionStorage).filter(k => k.startsWith("ui-baseline.saw "))) {
      for (const line of JSON.parse(sessionStorage.getItem(key))) tell(JSON.stringify(line));
      sessionStorage.removeItem(key);
    }
  } catch { /* a sandboxed frame has no storage, and can't reload the page */ }
  let said = 0;
  const journal = [];
  const saw = (kind, what) => {
    const line = [`${page} ${said++}`, kind, what];
    journal.push(line);
    try { sessionStorage.setItem(page, JSON.stringify(journal)); } catch { /* as above */ }
    tell(JSON.stringify(line));
  };
  const probe = window.__probe = { asked: 0, answered: 0, heard: 0, emit() {} };
  // Taken before page time is stopped: scroll, resize and visibility events only arrive with a drawn frame.
  const frame = window.requestAnimationFrame.bind(window);
  probe.drawn = () => new Promise(done => frame(() => frame(() => done())));
  const note = what => void saw("outside", what);
  window.open = url => (note("window.open " + url), null);
  navigator.sendBeacon = url => (note("sendBeacon " + url), true);
  // Copying replaces what the person has on the clipboard, and reading it takes what other programs put there.
  // Nothing gets that far here.
  for (const name of ["writeText", "write", "readText", "read"]) if (window.Clipboard) Clipboard.prototype[name] = async () => (note("clipboard " + name), name === "read" ? [] : name === "readText" ? "" : undefined);
  const run = Document.prototype.execCommand;
  Document.prototype.execCommand = function (command, ...rest) {
    if (!/^(copy|cut|paste)$/i.test(command)) return run.call(this, command, ...rest);
    note("clipboard " + command);
    return true;
  };
  if (navigator.share) Navigator.prototype.share = async () => note("share");
  window.Notification = class { static permission = "granted"; static requestPermission = async () => (note("asked for notifications"), "granted"); constructor(t) { note("notification " + t); } };
  const play = HTMLMediaElement.prototype.play;
  HTMLMediaElement.prototype.play = function () { note("media play"); return play.call(this); };
  document.addEventListener("play", () => note("media started"), true);
  if (navigator.mediaDevices) navigator.mediaDevices.getUserMedia = async () => { note("microphone"); throw new Error("not in tests"); };
  window.addEventListener("securitypolicyviolation", e => saw("error", `blocked by policy: ${e.effectiveDirective} ${e.blockedURI}`));

  // One conversation never shows two projects' text, not even for one frame.
  const pattern = new RegExp(markers, "g");
  const scan = () => {
    const main = document.querySelector("main");
    if (!main) return;
    // A menu of projects names them all on purpose.
    let text = "";
    const walk = document.createTreeWalker(main, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, n => n.nodeName === "SELECT" ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT);
    while (walk.nextNode()) if (walk.currentNode.nodeType === Node.TEXT_NODE) text += walk.currentNode.data;
    text += [...main.querySelectorAll("textarea, input")].map(f => " " + f.value).join("");
    const found = [...new Set(text.match(pattern) ?? [])].sort().join(" + ");
    if (found.includes("+")) saw("leak", found);
  };
  if (watch) new MutationObserver(scan).observe(document, { childList: true, subtree: true, characterData: true });

  if (!desktop) {
    const real = window.fetch;
    window.fetch = async (url, init) => {
      const counted = String(url).startsWith("/api/invoke/");
      if (counted) {
        probe.asked++;
        // A reload can cancel a request on its way out. Having asked is what counts.
        saw("asked", String(url).slice(12));
      }
      try {
        const r = await real.call(window, url, init);
        const body = await r.blob();
        return new Response(body, { status: r.status, headers: r.headers });
      } finally {
        if (counted) probe.answered++;
      }
    };
    window.EventSource = class extends EventSource {
      constructor(url) { super(url);
        this.addEventListener("message", () => probe.heard++);
        this.addEventListener("open", () => (probe.down = probe.closed = false));
        this.addEventListener("error", () => { probe.down = true; probe.closed = this.readyState === EventSource.CLOSED; });
      }
    };
    return;
  }
  // tauri.conf.json's freezePrototype.
  Object.freeze(Object.prototype);
  let next = 1;
  const callbacks = new Map(), listening = new Map();
  probe.emit = (event, payload) => {
    for (const [id, l] of listening) if (l.event === event) callbacks.get(l.handler)?.({ event, id, payload });
  };
  window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: (_, id) => listening.delete(id) };
  window.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback: (cb, once) => {
      const id = next++;
      callbacks.set(id, once ? e => { callbacks.delete(id); cb?.(e); } : cb);
      return id;
    },
    unregisterCallback: id => callbacks.delete(id),
    convertFileSrc: (path, protocol = "asset") => `${protocol}://localhost/${encodeURIComponent(path)}`,
    async invoke(cmd, args) {
      if (cmd === "plugin:event|listen") {
        const id = next++;
        listening.set(id, args);
        return id;
      }
      if (cmd === "plugin:event|unlisten") return void listening.delete(args.eventId);
      probe.asked++;
      saw("asked", cmd);
      const r = await window.__councilCall(cmd, args instanceof Uint8Array ? { bytes: args.length } : JSON.parse(JSON.stringify(args ?? {})));
      probe.answered++;
      if ("error" in r) throw r.error;
      return r.ok;
    },
  };
}

/**
 * Open the app. With `clock` (the default) page time stands still except in `advance`, so nothing a
 * scenario proves depends on how fast this computer is. Measurements
 * pass clock: false, which also leaves out the watching that would slow the page.
 */
export async function open(browser, site, backend, { remote = false, width = 1400, height = 900, touch = false, scale = 1, clock = true, intercept = clock, dark = false, before } = {}) {
  Object.assign(site, { remote, backend, paired: true, refuse: false, media: [], sent: [] });
  const outside = [], errors = [], leaks = new Set(), asked = [];
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: scale, hasTouch: touch, isMobile: touch, colorScheme: dark ? "dark" : "light",
    reducedMotion: "reduce", locale: "en-US", timezoneId: "UTC", serviceWorkers: "block" });
  await context.exposeBinding("__councilCall", (_, cmd, args) => site.backend.call(cmd, args));
  await context.addInitScript(prepare, { desktop: !remote, markers: MARKERS.source, watch: clock });
  if (before) await context.addInitScript(before);
  const page = await context.newPage();
  const told = new Set();
  const cdp = await context.newCDPSession(page);
  cdp.on("Runtime.bindingCalled", ({ name, payload }) => {
    if (name !== "__councilSaw") return;
    const [id, kind, what] = JSON.parse(payload);
    if (told.has(id)) return;
    told.add(id);
    ({ outside: () => outside.push(what), error: () => errors.push(what), leak: () => leaks.add(what), asked: () => asked.push(what) })[kind]();
  });
  await cdp.send("Runtime.enable");
  await cdp.send("Runtime.addBinding", { name: "__councilSaw" });
  /** What the page itself asked for. The full Chromium also fetches the tab's icon, which has no kind of its own. */
  const requested = new Set();
  page.on("request", r => {
    if (r.url().startsWith(site.origin + "/")) {
      if (r.resourceType() !== "other") requested.add(r.url().slice(site.origin.length));
    } else if (!/^(data|blob|council-visual):/.test(r.url())) outside.push("request " + r.url());
  });
  page.on("websocket", s => outside.push("websocket " + s.url()));
  page.on("download", d => outside.push("download " + d.suggestedFilename()));
  page.on("popup", p => outside.push("window " + p.url()));
  // Intercepting requests turns the browser's cache off, which a warm start needs.
  if (intercept) await context.route(url => !url.href.startsWith(site.origin + "/"), route => {
    const url = route.request().url();
    // The window's own scheme for shared images, which Rust answers (visuals::respond).
    const id = !remote && url.match(/^council-visual:\/\/localhost\/([0-9a-f-]{36})$/)?.[1];
    if (!id) return route.abort();
    site.media.push(id);
    const v = backend.data.visuals.find(v => v.id === id);
    return v?.state === "ok" ? route.fulfill({ contentType: v.mime, body: PNG }) : route.fulfill({ status: 404, body: "" });
  });
  page.on("pageerror", e => errors.push(String(e)));
  page.on("dialog", d => { errors.push("dialog: " + d.message()); void d.dismiss(); });
  page.setDefaultTimeout(8_000);
  if (clock) {
    await page.clock.install({ time: T0 });
    await page.clock.pauseAt(T0 + 1000);
  }
  backend.deliver = async (name, payload) => {
    if (remote) {
      const heard = await page.evaluate(() => window.__probe.heard);
      const sent = site.emit(name, payload);
      if (sent) await page.waitForFunction(n => window.__probe.heard >= n, heard + sent, { polling: 5 });
    } else await page.evaluate(([n, p]) => window.__probe.emit(n, p), [name, payload]);
  };

  // One full trip through the page's own task queue, which the stopped clock leaves alone.
  const turn = () => page.evaluate(() => new Promise(done => {
    const c = new MessageChannel();
    c.port1.onmessage = () => { c.port1.close(); done([window.__probe.asked, window.__probe.answered]); };
    c.port2.postMessage(0);
  }));
  const w = {
    page, context, backend, site, remote,
    /** Let everything already due happen: a drawn frame, calls, answers and what they lead to, but no timers. */
    async settle() {
      if (clock) await page.evaluate(() => window.__probe.drawn());
      for (let quiet = 0, last = -1; quiet < 2;) {
        const [asked, answered] = await turn();
        await backend.settled();
        quiet = asked - answered <= backend.held && asked === last ? quiet + 1 : 0;
        last = asked;
      }
    },
    /** Move page time on in steps, answering whatever each step asks for. */
    async advance(ms, step = 100) {
      await w.settle();
      for (let t = 0; t < ms; t += step) {
        await page.clock.runFor(Math.min(step, ms - t));
        await w.settle();
      }
    },
    /** The files the server sent because the page asked, after the first `from` answers. */
    files: from => site.sent.slice(from).filter(r => r.kind !== "api" && requested.has(r.url)),
    /** Everything that went outside, leaked between projects or broke since the window opened, whatever was reloaded since. */
    async trouble() {
      // One round trip on the same channel, so that whatever the page said before it has arrived.
      await cdp.send("Runtime.evaluate", { expression: "0" }).catch(() => {});
      const arrived = backend.calls.map(c => c.cmd);
      const cancelled = asked.filter(cmd => { const n = arrived.indexOf(cmd); if (n >= 0) arrived.splice(n, 1); return n < 0 && acts(cmd); });
      return { outside: [...outside], cancelled, leaks: [...leaks], errors: [...errors, ...backend.failures] };
    },
    close: () => context.close(),
  };
  await page.goto(site.origin + "/");
  await page.getByRole("navigation", { name: "Main" }).waitFor({ state: "attached" });
  if (clock) await w.advance(1000);
  return w;
}
