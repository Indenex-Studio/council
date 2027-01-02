// Deliberate faults, put into the real page before it starts. If a check can't see its fault, a passing
// run means nothing, so `run.mjs --faults` fails when one gets through. Caught means that the comparison with
// production calls it worse, in a line that has `caughtBy` in it.

/** When a project is picked: one of them, or any. */
const onProject = (body, id = "‹p") => `addEventListener("click", e => { if (e.target.closest?.("header details button")?.textContent.includes("${id}")) setTimeout(() => { ${body} }, 50); }, true);`;

const onClick = (selector, body) => `addEventListener("click", e => { if (e.target.closest?.(${JSON.stringify(selector)})) setTimeout(() => { ${body} }, 50); }, true);`;
const call = (cmd, args) => `window.__TAURI_INTERNALS__.invoke("${cmd}", ${JSON.stringify(args)}).catch(() => {})`;
const onReady = body => `addEventListener("DOMContentLoaded", () => { ${body} });`;
const style = css => onReady(`const s = document.createElement("style"); s.textContent = ${JSON.stringify(css)}; document.head.append(s);`);
/** Events the page never hears, as if the front end had ignored them. */
const deaf = test => `{ const p = window.__probe, emit = p.emit; p.emit = (name, e) => { if (!(${test})) emit(name, e); }; }`;

/** Changes a call on its way out of the page. `args` is a copy. */
const redirect = body => `{ const t = window.__TAURI_INTERNALS__, invoke = t.invoke; t.invoke = (cmd, given) => { const args = { ...given }; ${body}; return invoke(cmd, args); }; }`;

export const FAULTS = [
  { name: "a message goes to another project", scenario: "keyboard", caughtBy: "Enter sends the message once, to the seats shown", inject: redirect(`if (cmd === "project_chat_send") args.projectId = "p1"`) },
  { name: "a message takes another project's picture along", scenario: "sending from several places", caughtBy: "a message goes to its own project, with its own picture",
    inject: redirect(`if (cmd === "project_chat_send" && args.projectId === "p1") args.images = ["image-1"]`) },
  { name: "a message without a picture takes the last one along", scenario: "sending from several places", caughtBy: "a message without a picture takes none along",
    inject: redirect(`if (cmd === "project_chat_send" && !args.images.length) args.images = ["image-1"]`) },
  { name: "a worker's message goes to another project's worker", scenario: "sending from several places", caughtBy: "a worker's message goes to that worker", inject: redirect(`if (cmd === "thread_send") args.id = "p0-w1"`) },
  { name: "a phone's message goes to another project", scenario: "sending from several places on a phone", caughtBy: "a message goes to its own project, with its own picture",
    inject: `{ const real = window.fetch; window.fetch = (url, init) => real(url, String(url).endsWith("/project_chat_send") ? { ...init, body: init.body.replace('"p1"', '"p0"') } : init); }` },
  { name: "a view copies something", scenario: "every view on the desktop", caughtBy: "reaches nothing outside Council", inject: onProject(`navigator.clipboard.writeText("x")`) },
  { name: "a view copies something the old way", scenario: "every view on a phone", caughtBy: "reaches nothing outside Council", inject: onProject(`document.execCommand("copy")`) },
  { name: "something is copied as the page reloads", scenario: "preferences", caughtBy: "reaches nothing outside Council", inject: `addEventListener("pagehide", () => navigator.clipboard.writeText("x"));` },
  { name: "opening a project saves the picture on the clipboard", scenario: "every view on the desktop", caughtBy: "starts, approves and changes nothing", inject: onProject(call("clipboard_image", {})) },
  { name: "a missing image is described like any other", scenario: "media on the desktop", caughtBy: "a missing image still has its description",
    inject: `addEventListener("error", e => { if (e.target.tagName === "IMG") e.target.alt = "Shared image"; }, true);` },
  { name: "Escape takes the video away and leaves its error open", scenario: "media on the desktop", caughtBy: "a missing video can be closed from the keyboard",
    inject: `addEventListener("keydown", e => { if (e.key === "Escape") { e.stopImmediatePropagation(); e.preventDefault(); document.querySelector("video")?.remove(); } }, true);` },
  { name: "a phone's Close button takes the video away and leaves its error open", scenario: "media on a phone", caughtBy: "a missing video can be closed with its button",
    inject: `addEventListener("click", e => { if (e.target.closest?.('[aria-label="Close Visual Studio"]')) { e.stopImmediatePropagation(); document.querySelector("video")?.remove(); } }, true);` },
  { name: "reading a review approves a request", scenario: "requests and reviews", caughtBy: "reading reviews: starts, approves and changes nothing",
    inject: onProject(call("thread_answer", { id: "p4-w2", itemId: "p4-w2-ask", allow: true }), "‹p1›") },
  { name: "reading a review comments on GitHub", scenario: "requests and reviews", caughtBy: "reading reviews: starts, approves and changes nothing",
    inject: onProject(call("github_issue_create", { projectId: "p1", title: "x", body: "x" }), "‹p1›") },
  { name: "Approve answers a second request a little later", scenario: "requests and reviews", caughtBy: "starts, approves and changes nothing",
    inject: `addEventListener("click", e => { if (e.target.closest?.("button")?.innerText.trim() === "Approve") setTimeout(() => ${call("thread_answer", { id: "p4-w2", itemId: "p4-w2-ask", allow: true, remember: false })}, 1500); }, true);` },
  { name: "opening media starts a worker", scenario: "media on the desktop", caughtBy: "opening media: starts, approves and changes nothing",
    inject: onClick('main [title*="Frame 3"]', call("thread_resume", { id: "p5-w1" })) },
  { name: "closing media deletes it", scenario: "media on the desktop", caughtBy: "starts, approves and changes nothing",
    inject: `addEventListener("keydown", e => { if (e.key === "Escape") setTimeout(() => ${call("visual_delete", { id: "x" })}, 3000); }, true);` },
  { name: "the last thing a visit opens starts a turn seconds later", scenario: "every view on the desktop", caughtBy: "the whole visit: starts, approves and changes nothing",
    inject: `let n = 0; addEventListener("click", e => { if (e.target.closest?.("header details button")?.textContent.includes("‹p0›") && ++n === 2) setTimeout(() => ${call("project_chat_send", { projectId: "p0", text: "go" })}, 4000); }, true);` },
  { name: "worker updates are dropped", scenario: "300 workers", caughtBy: "100 changes at once all show", inject: deaf(`e.kind === "status"`) },
  { name: "one worker's updates are dropped", scenario: "300 workers", caughtBy: "a single change shows", inject: deaf(`e.kind === "status" && e.thread_id === "p4-w18"`) },
  { name: "the open worker's new messages are dropped", scenario: "switch workers midstream", caughtBy: "the open worker's new message shows once", inject: deaf(`e.kind === "item"`) },
  { name: "a hidden Tab stop", scenario: "keyboard in a narrow window", caughtBy: "Tab only stops on things that can be seen",
    inject: onReady(`const b = document.createElement("button"); b.textContent = "Extra"; b.style.cssText = "position: fixed; left: -500px"; document.body.prepend(b);`) },
  { name: "less conversation, where there is only just enough", scenario: "layout, desktop 951", caughtBy: "at least 120px of conversation is readable", inject: style("main textarea { min-height: 160px !important }") },
  { name: "one button too many at the top of a phone", scenario: "layout, phone 390", caughtBy: "the buttons at the top share one row", inject: style("header .tools::after { content: ''; width: 90px; flex: none } header .tools > button { padding: 0 10px !important }") },
  { name: "a message box off screen", scenario: "layout, desktop 900", caughtBy: "the message box is wholly on screen", inject: style("main [aria-label=\"Message\"] { position: relative; top: 300px }") },
  // Each of these is on its way out of a page that a reload then replaces.
  { name: "a window opens as the page reloads", scenario: "preferences", caughtBy: "reaches nothing outside Council", inject: `addEventListener("pagehide", () => window.open("https://example.com"));` },
  { name: "only the first page opens a window, before it is reloaded", scenario: "cold and warm on the desktop", caughtBy: "reaches nothing outside Council",
    inject: onReady(`if (!sessionStorage.seen) { sessionStorage.seen = "1"; window.open("https://example.com"); }`) },
  { name: "a window opens before a lost connection reloads the page", scenario: "reconnect on a phone", caughtBy: "reaches nothing outside Council", inject: `addEventListener("pagehide", () => window.open("https://example.com"));` },
  { name: "a phone starts a turn as the page reloads", scenario: "cold and warm on a phone", caughtBy: "starts, approves and changes nothing",
    inject: `addEventListener("pagehide", () => fetch("/api/invoke/project_chat_send", { method: "POST", headers: { "x-council": "1" }, body: "{}", keepalive: true }));` },
  { name: "a page approves a request and reloads", scenario: "preferences", caughtBy: "starts, approves and changes nothing",
    inject: `addEventListener("pagehide", () => ${call("thread_answer", { id: "p4-w2", itemId: "p4-w2-ask", allow: true })});` },
  { name: "two projects mix just before a reload", scenario: "preferences", caughtBy: "never mixes two projects",
    inject: `addEventListener("beforeunload", () => { const s = document.createElement("span"); s.textContent = "‹p7›‹p8›"; document.querySelector("main")?.append(s); });` },
  { name: "a blocked request just before a reload", scenario: "preferences", caughtBy: "asks for nothing the content policy blocks",
    inject: onReady(`if (!sessionStorage.seen) { sessionStorage.seen = "1"; document.body.append(Object.assign(new Image(), { src: "https://example.com/pixel.png" })); }`) },
  { name: "a warm start fetches a file again", scenario: "cold and warm on the desktop", caughtBy: "warm start: file .png", inject: onReady(`document.body.append(Object.assign(new Image(), { src: "/icon-256.png?" + Math.random(), hidden: true }))`) },
  { name: "opening a project again reads its group chats again", scenario: "cold and warm on the desktop", caughtBy: "warm project: project_group_chats 0",
    inject: onProject(call("project_group_chats", { projectId: "p0" }), "‹p0›") },
  { name: "opening a project approves a request", scenario: "requests and reviews", caughtBy: "starts, approves and changes nothing",
    inject: onProject(`window.__TAURI_INTERNALS__.invoke("thread_answer", { id: "p4-w2", itemId: "p4-w2-ask", allow: true })`) },
  { name: "opening a project starts a turn", scenario: "switch projects midstream", caughtBy: "starts, approves and changes nothing",
    inject: onProject(`window.__TAURI_INTERNALS__.invoke("project_chat_send", { projectId: "p3", text: "go" })`) },
  { name: "a phone starts a turn on its own", scenario: "every view on a phone", caughtBy: "starts, approves and changes nothing",
    inject: onProject(`fetch("/api/invoke/thread_resume", { method: "POST", headers: { "x-council": "1" }, body: "{}" })`) },
  { name: "a view loads an image from the internet", scenario: "every view on the desktop", caughtBy: "asks for nothing the content policy blocks",
    inject: onProject(`const s = document.createElement("img"); s.src = "https://example.com/pixel.png"; document.body.append(s)`), },
  { name: "a view opens a web page", scenario: "every view on the desktop", caughtBy: "reaches nothing outside Council", inject: onProject(`window.open("https://example.com")`) },
  { name: "hidden media plays", scenario: "media on the desktop", caughtBy: "reaches nothing outside Council", inject: onProject(`document.createElement("video").play().catch(() => {})`) },
  { name: "another project's text flashes for one task", scenario: "switch projects midstream", caughtBy: "never mixes two projects",
    inject: onProject(`const s = document.createElement("span"); s.textContent = "‹p7›"; document.querySelector("main").append(s); queueMicrotask(() => setTimeout(() => s.remove(), 0))`) },
  { name: "a view keeps reading in the background", scenario: "left alone", caughtBy: "reads nothing while left alone, after leaving views that refresh",
    inject: onProject(`setInterval(() => window.__TAURI_INTERNALS__.invoke("workers_list"), 60000)`) },
  { name: "switching loses the draft", scenario: "switch projects midstream", caughtBy: "the first draft survives the round trip",
    inject: onProject(`for (const f of document.querySelectorAll("main textarea")) { f.value = ""; f.dispatchEvent(new Event("input", { bubbles: true })); }`) },
  { name: "switching loses the reader's place", scenario: "switch projects midstream", caughtBy: "the reader's place is kept across switches",
    inject: onProject(`setTimeout(() => { const b = document.querySelector("main [data-item]")?.parentElement; if (b) b.scrollTop = b.scrollHeight; }, 500)`) },
  { name: "focus can't be seen", scenario: "keyboard", caughtBy: "every Tab stop shows its focus",
    inject: `addEventListener("DOMContentLoaded", () => { const s = document.createElement("style"); s.textContent = "nav *:focus-visible { outline: none !important }"; document.head.append(s); })` },
  { name: "the page scrolls sideways", scenario: "layout, phone 390", caughtBy: "the page never scrolls sideways",
    inject: `addEventListener("DOMContentLoaded", () => { const d = document.createElement("div"); d.style.cssText = "position: absolute; top: 0; left: 0; width: 480px; height: 1px"; document.documentElement.style.overflow = document.body.style.overflow = "visible"; document.body.append(d); })` },
];
