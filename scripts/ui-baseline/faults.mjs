// Deliberate faults, put into the real page before it starts. If a check can't see its fault, a passing
// run means nothing, so `run.mjs --faults` fails when one gets through.

const onProject = body => `addEventListener("click", e => { if (e.target.closest?.('nav [title*="‹p"]')) setTimeout(() => { ${body} }, 50); }, true);`;

export const FAULTS = [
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
