// Run with Node 24, cached Playwright and system Chromium. All source fixtures,
// browser state and profiles live in a disposable directory on Linux tmpfs.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createRequire, stripTypeScriptTypes } from "node:module";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const base = "c3c98b56ace85d2be12d2ef9e172ea5fa4e88a34";
const here = dirname(fileURLToPath(import.meta.url));
const ram = mkdtempSync("/dev/shm/council-test-attachments-");
const images = "src/lib/images.svelte.ts";
const worker = "src/views/WorkerTimeline.svelte";
const original = file => execFileSync("git", ["show", base + ":" + file], { cwd: here, encoding: "utf8" });
const patched = file => readFileSync(join(ram, file), "utf8");

// Exercise the actual input action, API wrappers and worker guards. Snapshot
// the Svelte runes on each evaluation. This does not compile Svelte markup.
function fixture(read) {
  const view = read(worker);
  const guards = [...view.matchAll(/const (?:claudeWeb|canAttach|canSend) = \$derived\([\s\S]*?\);/g)].map(m => m[0]).join("\n");
  const handlers = view.slice(view.indexOf("async function send()"), view.indexOf("async function remove()"));
  const source = [original("src/lib/api.svelte.ts"), original("src/lib/enter.ts"), read(images),
    `function worker(t, draft, canAct = true) {
      const timeline = { canAct, mutate: fn => fn() };
      const id = "worker", scroller = null;
      ${guards}
      ${handlers}
      return { canAttach, canSend: typeof canSend !== "undefined" && canSend, send, onKey };
    }`].join("\n");
  return stripTypeScriptTypes(source.replace(/^import .*$/gm, "").replace(/^export /gm, "")
    .replaceAll("import.meta.env.DEV", "false"));
}

async function check(page, { desktop, before }) {
  await page.setContent('<div><textarea></textarea></div>');
  if (desktop) await page.evaluate(() => { window.__TAURI_INTERNALS__ = {}; });
  await page.addScriptTag({ content: `
    const $state = value => value, $derived = $state;
    const calls = [];
    let clipboard = null;
    async function tauriInvoke(cmd, args) {
      calls.push([cmd, args]);
      if (cmd === "clipboard_image") return clipboard;
      if (cmd === "chat_image_add") return "upload";
      if (cmd !== "thread_send") throw Error(cmd);
    }
    // The Remote client gets only a synthetic paired HTTP response.
    window.fetch = async (path, req) => {
      if (!path.startsWith("/api/invoke/") || req.headers["x-council"] !== "1") throw Error(path);
      const cmd = path.split("/").pop();
      calls.push([cmd, JSON.parse(req.body)]);
      return { status: 200, json: async () => ({ ok: cmd === "chat_image_add" ? "upload" : null }) };
    };
    ${fixture(before ? original : patched)}
  ` });
  return page.evaluate(async ({ desktop, before }) => {
    const check = (ok, label) => { if (!ok) throw Error(label); };
    const node = document.querySelector("div"), field = node.querySelector("textarea");
    field.focus();
    // Script-created events are always untrusted. Call the registered handler
    // with a trusted-shaped fixture for WebKit's empty paste, never the OS clipboard.
    let listener;
    const register = node.addEventListener.bind(node);
    node.addEventListener = (name, fn, opts) => {
      if (name === "paste") listener = fn;
      register(name, fn, opts);
    };
    const nativePaste = (data = {}) => listener({ target: field, clipboardData: data, isTrusted: true });
    const file = new File([Uint8Array.from(atob("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs="),
      c => c.charCodeAt(0))], "fixture.gif", { type: "image/gif" });
    function event(name, text = "", image = false) {
      const data = new DataTransfer();
      if (text) data.setData("text/plain", text);
      if (image) data.items.add(file);
      const init = { bubbles: true, cancelable: true };
      const e = name === "paste" ? new ClipboardEvent(name, { ...init, clipboardData: data })
        : new DragEvent(name, { ...init, dataTransfer: data });
      field.dispatchEvent(e);
      return e.defaultPrevented;
    }
    const draft = Object.assign(new ImageDraft(), { text: "hello", posting: false, revision: 0 });
    const settled = async () => {
      for (let i = 0; i < 100 && draft.adding; i++) await new Promise(resolve => setTimeout(resolve, 5));
      check(!draft.adding, "upload stalled");
    };
    const local = { backend: "claude", account_id: "a", status: "idle" }; // legacy row, no cloud field
    const web = { ...local, cloud: true, session_id: "verified" };
    const options = t => ({ draft, enabled: worker(t, draft).canAttach, textOnly: t.cloud, scope: "a" });
    const action = imageInput(node, options(local));
    check(!!api.clipboardImage === desktop, "desktop-only clipboard API");
    check(!event("paste") && !event("paste", "text"), "leave synthetic empty and plain text pastes alone");
    nativePaste({ getData: () => "text" });
    field.blur();
    nativePaste();
    field.focus();
    check(!calls.length, "unexpected clipboard access");
    nativePaste();
    await settled();
    check(calls.length === Number(desktop), "empty paste lookup count");
    if (before) {
      check(draft.blocked && worker(web, draft).canAttach, "expected both regressions on main");
      return "reproduced both regressions";
    }
    check(!draft.blocked && worker(local, draft).canSend, "empty paste blocked text");
    calls.length = 0;
    nativePaste({ types: ["text/html"] });
    check(!calls.length, "unrelated clipboard type");
    draft.imageError = "previous failure";
    nativePaste();
    await settled();
    check(draft.imageError === "previous failure", "lost earlier error");
    draft.imageError = "";
    nativePaste({ types: ["image/png"] });
    await settled();
    check(draft.blocked, "missing advertised image silently ignored");
    draft.imageError = "";
    draft.pending = Array.from({ length: 10 }, (_, i) => ({ id: String(i) }));
    nativePaste();
    await settled();
    check(draft.pending.length === 10 && !draft.blocked, "empty paste at the limit");
    draft.pending = [];
    if (desktop) {
      clipboard = "gtk-id";
      nativePaste();
      await settled();
      check(draft.pending[0]?.id === "gtk-id", "GTK fallback failed");
      draft.pending = [];
      let finish;
      clipboard = new Promise(resolve => { finish = resolve; });
      nativePaste();
      check(draft.adding === 1, "missing pending screenshot guard");
      action.update(options(web));
      finish("stale");
      await new Promise(resolve => setTimeout(resolve, 0));
      check(!draft.adding && !draft.pending.length, "late screenshot after switching to cloud");
    } else check(!calls.length, "Remote accessed host clipboard");
    calls.length = 0;

    for (const backend of ["claude", "codex"]) {
      const t = { ...web, backend };
      action.update(options(t));
      check(!worker(t, draft).canAttach, "cloud picker enabled");
      nativePaste();
      check(!event("paste", "text") && !event("paste", "caption", true) && event("paste", "", true), "cloud paste handling");
      check(event("dragover", "", true) && !node.classList.contains("dragging") && event("drop", "", true), "cloud drop");
      await settled();
      check(!calls.length && !draft.pending.length && worker(t, draft).canSend, "cloud upload or sticky error");
      draft.pending.push({ id: "old" });
      const stale = worker(t, draft);
      check(!stale.canSend, "cloud accepted stale image");
      await stale.send();
      stale.onKey(new KeyboardEvent("keydown", { key: "Enter" }));
      check(!calls.length, "cloud sent stale image");
      draft.pending = [];
    }
    check(!worker({ ...web, session_id: null }, draft).canSend, "missing Claude session");
    await worker(web, draft).send();
    check(calls.length === 1 && calls[0][0] === "thread_send" && !calls[0][1].images.length, "cloud text follow-up");
    calls.length = 0;
    action.update(options(local));
    field.value = "A X B";
    field.setSelectionRange(2, 3);
    check(event("paste", "caption", true), "mixed paste");
    await settled();
    check(field.value === "A caption B" && draft.pending.length === 1, "mixed selection or duplicate image");
    check(calls[0][0] === "chat_image_add" && calls[0][1].data.startsWith("data:image/gif;base64,"), "file upload");
    draft.text = "";
    check(worker(local, draft).canSend && !worker(local, draft, false).canSend, "local image-only guard");
    await worker(local, draft).send();
    check(calls[1][0] === "thread_send" && calls[1][1].images.join() === "upload" && !draft.pending.length, "legacy send");
    check(event("drop", "", true), "local drop");
    await settled();
    check(draft.pending.length === 1 && calls.length === 3, "local drop upload");
    action.destroy();
    return desktop ? "desktop fixtures passed" : "Remote fixtures passed";
  }, { desktop, before });
}

let browser;
try {
  for (const file of [images, worker]) {
    mkdirSync(dirname(join(ram, file)), { recursive: true });
    writeFileSync(join(ram, file), original(file));
  }
  const patch = join(here, "attachments.patch");
  for (const flags of [["--check"], []]) {
    execFileSync("git", ["apply", "--whitespace=error", ...flags, patch], { cwd: ram });
  }
  assert.match(patched(worker), /textOnly: t\.cloud/);
  assert.match(patched(worker), /\{#if t\.cloud\}[^{}]+\{:else\}<AttachButton/);
  assert.match(patched(worker), /onclick=\{send\} disabled=\{!canSend\}/);
  process.env.TMPDIR = ram;
  const { chromium } = createRequire(import.meta.url)("playwright");
  browser = await chromium.launch({
    executablePath: process.env.CHROMIUM || "/usr/bin/chromium", chromiumSandbox: true,
    env: { HOME: ram, TMPDIR: ram, XDG_CONFIG_HOME: ram, XDG_CACHE_HOME: ram, PATH: process.env.PATH },
    args: ["--disable-background-networking", "--host-resolver-rules=MAP * ~NOTFOUND"],
  });
  for (const mode of [{ before: true, desktop: true }, { desktop: true }, { desktop: false }]) {
    const page = await browser.newPage({ offline: true, serviceWorkers: "block" });
    const requests = [];
    await page.route("**/*", route => { requests.push(route.request().url()); return route.abort(); });
    console.log(await check(page, mode));
    assert.equal(requests.length, 0);
    await page.close();
  }
  console.log("Checked against", base);
} finally {
  await browser?.close();
  rmSync(ram, { recursive: true, force: true });
}
