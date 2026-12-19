// Loaded only by check.py in a fresh browser context for each case.
import "../../src/app.css";
import { mount, tick } from "svelte";
import App from "../../src/App.svelte";
import { app } from "../../src/lib/state.svelte";
import { api } from "../../src/lib/api.svelte";
import { projects } from "../../src/lib/projects.svelte";
import { fire } from "../../src/lib/devmock";

const worker = new URLSearchParams(location.search).get("view") === "worker";
const project = { id: "P", name: "Layout", coordinator_account_id: "A", reviewer_account_id: null };
const thread = {
  id: "T", project_id: "P", account_id: "A", generation: 1, backend: "codex",
  title: "Arrival", kind: worker ? "worker" : "coordinator", status: "working", profile: "read_only",
};
const items = Array.from({ length: 40 }, (_, i) => ({
  id: "row-" + i, thread_id: "T", kind: i % 2 ? "user" : "assistant",
  label: "Reader", text: "History " + i + ". " + "A paragraph in the current conversation. ".repeat(6), created_at: i,
}));
api.threadGet = api.projectChat = async () => structuredClone({
  items, decisions: [], has_older: true, revision: String(items.length), unchanged: false,
  ...(worker ? { thread, running: true, dirty: null, delivery: null } :
    { coordinator: thread, coordinator_running: true, reviewer: null, reviewer_running: false }),
});
api.projectGroupChats = async () => [];
app.load = async () => {};
app.rightOpen = false;
projects.list = [project];
app.view = worker ? { kind: "thread", id: "T", projectId: "P" } : { kind: "project", id: "P", section: "chat" };
mount(App, { target: document.getElementById("app") });

const frame = () => new Promise(resolve => requestAnimationFrame(resolve));
const emit = event => fire("thread-event", {
  thread_id: "T", generation: 1, account_id: "A", project_id: "P", thread_kind: thread.kind, ...event,
});
const rect = el => el.getBoundingClientRect();
const drift = (a, b) => Math.max(...a.map((x, i) => Math.abs(x - b[i])));

window.measureArrival = async scenario => {
  await document.fonts.ready;
  // Let JumpNav's initial 2.5 s open-at-bottom pin expire.
  await new Promise(resolve => setTimeout(resolve, 2600));
  const find = selector => document.querySelector("main " + selector);
  const scroll = find(".scroll");
  const field = find(".composer textarea");
  const geometry = () => [find(".composer"), field].flatMap(el => {
    const { x, y, width, height } = rect(el);
    return [x, y, width, height];
  });
  const reading = scenario === "reading";
  if (scroll.scrollHeight < scroll.clientHeight * 2) throw Error("History must overflow");
  if (reading) {
    scroll.dispatchEvent(new WheelEvent("wheel", { deltaY: -700 }));
    scroll.scrollTop = Math.floor(scroll.scrollHeight / 3);
  } else scroll.scrollTop = scroll.scrollHeight;
  await frame();
  const anchor = [...scroll.querySelectorAll("[data-item]")].find(el => rect(el).top >= rect(scroll).top);
  const anchorY = rect(anchor).top;
  const baseline = geometry();
  const metrics = { composerPx: 0, anchorPx: 0, growthPx: 0, textPx: 0, boxPx: 0 };
  let start;
  let text = "";
  function sample() {
    metrics.composerPx = Math.max(metrics.composerPx, drift(baseline, geometry()));
    if (field.value !== "Unsent draft" || rect(field).bottom > innerHeight) throw Error("Composer lost or clipped");
    if (reading) {
      const current = find('[data-item="' + anchor.dataset.item + '"]');
      metrics.anchorPx = Math.max(metrics.anchorPx, Math.abs(rect(current).top - anchorY));
    }
    const replies = scroll.querySelectorAll('.live .md, [data-item="final"] .md');
    if (replies.length !== 1 || !replies[0].textContent.includes("First line")) throw Error("Missing or duplicate reply");
    const range = document.createRange();
    range.selectNodeContents(replies[0].querySelector("p"));
    const { x, y } = range.getClientRects()[0];
    const box = rect(replies[0].closest(".assistant"));
    return { line: [x, y], box: [box.x, box.y, box.width] };
  }
  const chunks = scenario === "short" ? 1 : 32;
  for (let i = 0; i < chunks; i++) {
    const chunk = i ? "\n\nParagraph " + i + ". " + "More text for the reader. ".repeat(5) : "First line of the response.";
    text += chunk;
    emit({ kind: "delta", turn_id: "arrival", message_id: "final", text: chunk });
    await tick();
    await frame();
    const point = sample().line;
    if (!reading && i === 23) start = point;
    if (start) metrics.growthPx = Math.max(metrics.growthPx, drift(start, point));
  }
  const live = sample();
  if (!reading && (live.line[1] < rect(scroll).top - 1 || live.line[1] >= rect(scroll).bottom)) throw Error("Reply start outside viewport");
  const item = { id: "final", thread_id: "T", kind: "assistant", text, created_at: 40 };
  items.push(item);
  thread.status = "idle";
  emit({ kind: "item", item });
  emit({ kind: "status", status: "idle", turn_id: "arrival" });
  // Include the delayed backend refresh and transient frames.
  const until = performance.now() + 450;
  do {
    await frame();
    const final = sample();
    metrics.textPx = Math.max(metrics.textPx, drift(live.line, final.line));
    metrics.boxPx = Math.max(metrics.boxPx, drift(live.box, final.box));
  } while (performance.now() < until);
  if (find(".live") || !find('[data-item="final"] .md').textContent.includes(chunks === 1 ? "First line" : "Paragraph 31")) {
    throw Error("Final reply incomplete");
  }
  return metrics;
};
