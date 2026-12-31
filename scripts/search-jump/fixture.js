// Loaded only by check.py in a fresh browser context for each case.
import "../../src/app.css";
import { mount } from "svelte";
import App from "../../src/App.svelte";
import { app } from "../../src/lib/state.svelte";
import { api } from "../../src/lib/api.svelte";
import { projects } from "../../src/lib/projects.svelte";

const banner = new URLSearchParams(location.search).has("banner");
const project = { id: "P", name: "Layout", coordinator_account_id: "A", reviewer_account_id: null };
const coordinator = {
  id: "T", project_id: "P", account_id: "A", generation: 1, backend: "claude",
  title: "Jumps", kind: "coordinator", status: "idle", profile: "read_only",
};
const start = new Date(2026, 4, 3, 9).getTime();
const written = (id, i, words) => ({
  id, thread_id: "T", kind: i % 2 ? "user" : "assistant", label: i % 2 ? "You" : "Claude",
  text: words + ". " + "A paragraph in the current conversation. ".repeat(8), created_at: start + i * 1000,
  data: null, ref: null, status: null,
});
const notice = n => ({
  id: "push-" + n, thread_id: "T", kind: "note", label: "Council", created_at: start + (100 + n) * 1000,
  data: null, ref: null, status: null,
  text: `[Council] Claude web thread ${n} pushed claude/branch-${n} at ${n.toString(16).padStart(40, "a")}. ` +
    "Council starts an independent review once the session marks its last commit finished, or when the branch stays unchanged for a while.",
});
const items = [
  ...Array.from({ length: 100 }, (_, i) => written("row-" + i, i, "History entry" + i)),
  ...Array.from({ length: 12 }, (_, i) => notice(i + 1)),
  ...Array.from({ length: 30 }, (_, i) => written("tail-" + i, 200 + i, "Recent entry" + i)),
];
api.projectChat = async (_, limit) => structuredClone({
  items: limit ? items.slice(-limit) : items, has_older: !!limit && items.length > limit,
  decisions: [], revision: String(limit), unchanged: false,
  coordinator, coordinator_running: true, reviewer: null, reviewer_running: false,
});
api.projectGroupChats = async () => [];
api.indexList = async () => ({ items: [], categories: [], tags: [], unindexed: 0 });
const status = await api.updateStatus();
api.updateStatus = async () => ({ ...status, ready: banner ? "9.9.9" : null, available: null });
app.load = async () => {};
projects.list = [project];
app.view = { kind: "project", id: "P", section: "chat" };
mount(App, { target: document.getElementById("app") });

const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
const find = selector => document.querySelector("main.centre " + selector);
const round = n => Math.round(n * 10) / 10;

// What the search result says and what the target row is, by role.
const roles = {
  user: ["You", row => row.matches(".chat > .scroll > .user")],
  assistant: ["Claude", row => row.matches(".chat > .scroll > .assistant:not(.live)")],
  notice: ["Council", row => row.matches(".chat > .scroll > .worker-updates li")],
};

window.measureJump = async (query, id, role, loaded) => {
  await document.fonts.ready;
  // Not optional: with these cases the update banner has to be there, or not.
  if (!!find(".banner") !== banner) throw Error("Wrong banner state");
  const scroller = find(".chat > .scroll");
  // A closed group of notices has no row for each one yet. Its heading shows that they are loaded.
  const present = !!find(role === "notice" ? ".worker-updates" : `[data-item="${id}"]`);
  if (present !== loaded) throw Error(`${id} is ${present ? "already" : "not"} loaded`);
  const [label, isRole] = roles[role];
  const fixed = () => [find(".chat > header"), find(".chat > .composer")].flatMap(el => {
    const { x, y, width, height } = el.getBoundingClientRect();
    return [x, y, width, height];
  });
  const result = { shellPx: 0, chatPx: 0, pagePx: 0, fixedPx: 0, clippedPx: 0 };
  const before = fixed();
  const sample = () => {
    const now = fixed();
    const centre = document.querySelector("main.centre").getBoundingClientRect();
    const max = (key, value) => { result[key] = round(Math.max(result[key], value)); };
    max("shellPx", document.querySelector("main.centre").scrollTop);
    max("chatPx", find(".chat").scrollTop);
    max("pagePx", document.scrollingElement.scrollTop + document.querySelector(".shell").scrollTop);
    max("fixedPx", Math.max(...now.map((x, i) => Math.abs(x - before[i]))));
    max("clippedPx", Math.max(0, centre.top - now[1], now[5] + now[7] - centre.bottom));
  };
  sample();
  find('.chat button[aria-label="Index"]').click();
  await frame();
  const input = find('[aria-label="Search this chat"]');
  input.value = query;
  input.dispatchEvent(new Event("input", { bubbles: true }));
  // The whole history is read for search only once the index is open.
  let hits = [];
  for (let i = 0; i < 120 && hits.length !== 1; i++) {
    await frame();
    hits = [...document.querySelectorAll(".cindex .list .line")];
  }
  if (hits.length !== 1) throw Error(`${hits.length} hits for ${query}`);
  sample();
  const who = hits[0].querySelector(".who").textContent;
  if (who !== label) throw Error(`The result is from ${who}, not ${label}`);
  const from = scroller.scrollTop;
  // The highlight fades after 2.2 s, which can be over before a slow computer has drawn enough still frames.
  // Record it when it is set.
  const marked = new Set();
  const marks = new MutationObserver(records => {
    for (const { target } of records) if (target.classList.contains("flash")) marked.add(target.dataset.item);
  });
  marks.observe(scroller, { subtree: true, attributeFilter: ["class"] });
  hits[0].click();
  // A reply jump scrolls smoothly. Watch every frame until it has been still for a while.
  let still = 0, last = NaN;
  for (let i = 0; i < 600 && still < 30; i++) {
    await frame();
    sample();
    still = scroller.scrollTop === last && marked.size ? still + 1 : 0;
    last = scroller.scrollTop;
  }
  marks.disconnect();
  if (!marked.size) throw Error("The jump did not mark its target");
  if (still < 30) throw Error("Jump did not settle");
  if ([...marked].join() !== id) throw Error(`The jump marked ${[...marked]}, not ${id}`);
  if (Math.abs(last - from) < 100) throw Error("The conversation did not scroll");
  const target = find(`[data-item="${id}"]`);
  if (!target) throw Error(`${id} is gone after the jump`);
  if (!isRole(target)) throw Error(`${id} is not a ${role} row`);
  const row = target.getBoundingClientRect();
  // A row counts as reached when its middle shows in every box that clips it.
  const middle = (row.top + row.bottom) / 2;
  const tall = row.height > (target.closest("ol") ?? scroller).clientHeight;
  for (const box of [target.closest("ol"), scroller]) {
    if (!box) continue;
    const { top, bottom } = box.getBoundingClientRect();
    if (tall ? row.top > bottom || row.bottom < top : middle < top || middle > bottom) throw Error("Target not visible");
  }
  // Nothing hidden may reach past the shell either. That is what let it scroll.
  const centre = document.querySelector("main.centre");
  result.overflowPx = centre.scrollHeight - centre.clientHeight;
  if (document.querySelector('.chat button[aria-label="Index"]').getAttribute("aria-expanded") === "true") {
    find('.chat button[aria-label="Index"]').click();
  }
  await frame();
  sample();
  return result;
};
