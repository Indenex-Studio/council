// Runs inside the page before a production build starts, in place of the Rust side. Synthetic data only.
// "tauri" answers like the desktop window's IPC, "remote" like Council Remote's fetch and event stream.
import type { Item, ThreadEvent } from "../../src/lib/api.svelte";
import { fire, mockInvoke, mockListen } from "../../src/lib/devmock";

declare global { interface Window { __profile: { transport: "tauri" | "remote"; items: number; reply: string }; bench: typeof bench } }

const { transport, items: count, reply: shape } = window.__profile;
const SECTIONS = [
  "## Step {n}: check the save system\n\nThe worker **finished** its pass over `src/save/slot_{n}.rs`. It found that a slot written during an autosave can be read before the rename completes, so the loader has to tolerate a missing file.",
  "- The loader retries once and then reports the slot as empty\n- `slot_{n}` keeps its previous contents until the rename\n- See [the notes](https://example.com/notes/{n}) for the *full* trace\n  - Nested detail with **bold** and `code`",
  "```rust\nfn load_slot_{n}(path: &Path) -> Result<Slot> {\n    let bytes = std::fs::read(path)?;\n    if bytes.len() < HEADER {\n        return Err(Error::Truncated);\n    }\n    decode(&bytes[HEADER..])\n}\n```",
  "| Check | Result | Time |\n|---|---|---|\n| Unit tests {n} | passed | 12 s |\n| Types | passed | 4 s |\n| Offline harness | passed | 31 s |",
  "1. Merge the loader change first.\n2. Then start the documentation worker again.\n3. Finally check thread 1 and T2, because both touch the same module.",
  "> The earlier report named the wrong commit {n}, so its numbers are left out.\n\nNothing else changed for players. The next section repeats the measurement with a warm cache and compares it with the first run.",
];
const section = (n: number) => SECTIONS[n % SECTIONS.length].replaceAll("{n}", String(n));
export const longReply = (chars: number, seed = 0) => {
  let text = "";
  for (let n = seed; text.length < chars; n++) text += (text ? "\n\n" : "") + section(n);
  return text;
};

// The least favourable replies: a single block that grows until the end.
const written = (chars: number, seed: number) => {
  const lines = Array.from({ length: Math.ceil(chars / 50) }, (_, i) => `step ${i} checks the save slot before the rename`);
  return shape === "code" ? "```\n" + lines.join("\n") + "\n```" : shape === "list" ? "- " + lines.join("\n- ") : longReply(chars, seed);
};

const T0 = Date.now() - 86_400_000;
const LABELS = ["command", "read", "edit", "search", "mcp"];
function history(thread_id: string): Item[] {
  return Array.from({ length: count }, (_, i) => {
    const kind = ["user", "tool", "tool", "tool", "assistant", "note", "assistant", "tool"][i % 8];
    const label = kind === "tool" ? LABELS[i % 5] : kind === "user" ? "You" : "Claude";
    const text = kind === "tool" ? `cargo test save_${i}` : kind === "note" ? `[Council] Thread 1 reported step ${i}`
      // Each chat has its own text, so opening one never fills the Markdown cache for the other.
      : `${thread_id === "c1" ? "Project" : "Worker"} step ${i}. ` + (kind === "user" ? "Please look at this." : longReply(900 + (i % 5) * 500, i));
    return { id: `${thread_id}-${i}`, thread_id, kind, label, text, status: kind === "tool" ? "ok" : null, ref: null,
      data: kind === "tool" ? { input: { command: text }, output: "ok" } : null, created_at: T0 + i * 1000 } as unknown as Item;
  });
}
const rows: Record<string, Item[]> = { c1: history("c1"), t2: history("t2") };
const seat: Record<string, { account_id: string; generation: number; status: string }> = {
  c1: { account_id: "a1", generation: 0, status: "working" }, t2: { account_id: "a3", generation: 0, status: "working" } };
let revision = 0;
const calls: Record<string, number> = {};

const clone = <T>(v: T): T => (v === undefined ? v : JSON.parse(JSON.stringify(v)));
async function answer(cmd: string, args: Record<string, unknown> = {}): Promise<unknown> {
  calls[cmd] = (calls[cmd] ?? 0) + 1;
  const id = cmd === "project_chat" && args.projectId === "p1" ? "c1" : cmd === "thread_get" && args.id === "t2" ? "t2" : null;
  const view = await mockInvoke<Record<string, any>>(cmd, id && args.limit === undefined ? { ...args, limit: 1 } : args);
  if (!id) return clone(view);
  const limit = typeof args.limit === "number" ? args.limit : rows[id].length;
  const ids = args.messageIds as string[] | undefined ?? (args.messageId ? [args.messageId as string] : null);
  const page = ids ? rows[id].filter(i => ids.includes(i.id)) : limit ? rows[id].slice(-limit) : [];
  const known = `${id}:${revision}:${limit}`;
  const unchanged = args.known === known;
  const thread = { ...(id === "c1" ? view.coordinator : view.thread), ...seat[id] };
  return clone({ ...view, ...(id === "c1" ? { coordinator: thread, coordinator_running: true } : { thread, running: true }),
    decisions: [], items: unchanged ? [] : page, has_older: rows[id].length > limit, revision: known, unchanged });
}

if (transport === "tauri") {
  const callbacks = new Map<number, (e: unknown) => void>();
  let next = 1;
  const w = window as any;
  w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
  w.__TAURI_INTERNALS__ = {
    metadata: { currentWindow: { label: "main" }, currentWebview: { label: "main", windowLabel: "main" } },
    transformCallback(cb: (e: unknown) => void) { callbacks.set(next, cb); return next++; },
    unregisterCallback(id: number) { callbacks.delete(id); },
    convertFileSrc: (path: string) => path,
    async invoke(cmd: string, args: Record<string, any> = {}) {
      if (cmd === "plugin:event|listen") {
        const event = args.event as string, id = args.handler as number;
        mockListen(event, payload => callbacks.get(id)?.({ event, id, payload }));
        return id;
      }
      if (cmd === "plugin:event|unlisten") { callbacks.delete(args.eventId); return; }
      return answer(cmd, args);
    },
  };
} else {
  const native = window.fetch.bind(window);
  window.fetch = async (input, init) => {
    const cmd = String(input).match(/^\/api\/invoke\/(\w+)$/)?.[1];
    if (!cmd) return native(input, init);
    try {
      return new Response(JSON.stringify({ ok: await answer(cmd, JSON.parse(String(init?.body ?? "{}"))) ?? null }));
    } catch (e) { return new Response(JSON.stringify({ error: String(e) })); }
  };
  const names = ["thread-event", "chat-event", "projects-changed", "parked-changed", "decision", "account-limit"];
  (window as any).EventSource = class extends EventTarget {
    static CLOSED = 2;
    readyState = 1;
    onmessage?: (e: { data: string }) => void;
    onopen?: () => void;
    constructor() {
      super();
      for (const name of names) mockListen(name, payload => this.onmessage?.({ data: JSON.stringify({ name, payload }) }));
      setTimeout(() => this.onopen?.());
    }
    close() {}
  };
}

// ---- driven by scripts/chat-profile.mjs ----------------------------------------------------------
type Input = { at: number; delay: number; paint: number };
const samples = { sync: [] as number[], frames: [] as number[], long: [] as number[], inputs: [] as Input[] };
let recording = false;
let last = 0;
requestAnimationFrame(function frame(t) {
  if (recording && last) samples.frames.push(t - last);
  last = t;
  requestAnimationFrame(frame);
});
new PerformanceObserver(list => { if (recording) for (const e of list.getEntries()) samples.long.push(e.duration); }).observe({ entryTypes: ["longtask"] });
for (const type of ["keydown", "wheel"]) addEventListener(type, e => {
  if (!recording || !e.isTrusted) return;
  const at = e.timeStamp, delay = performance.now() - at;
  // The task after the next frame callback runs once that frame's layout and paint are done.
  requestAnimationFrame(() => {
    const { port1, port2 } = new MessageChannel();
    port1.onmessage = () => samples.inputs.push({ at, delay, paint: performance.now() - at });
    port2.postMessage(null);
  });
}, { capture: true, passive: true });

const pause = (ms: number) => new Promise(resolve => setTimeout(resolve, ms));
function emit(e: Record<string, unknown> & { thread_id: string }) {
  const { account_id, generation } = seat[e.thread_id];
  fire("thread-event", clone({ generation, account_id, project_id: "p1", ...e }) as unknown as ThreadEvent);
}
async function settled(condition: () => boolean, what: string) {
  for (const until = performance.now() + 10_000; !condition();) {
    if (performance.now() > until) throw Error("Timed out waiting for " + what);
    await new Promise(requestAnimationFrame);
  }
}
let made = 0;
function add(thread_id: string, kind: string, text: string, extra: object = {}, silent = false): Item {
  const item = { id: `new-${++made}`, thread_id, kind, label: "command", text, status: null, ref: null, data: null, created_at: Date.now() + made, ...extra } as unknown as Item;
  rows[thread_id].push(item);
  revision++;
  if (!silent) emit({ kind: "item", thread_id, item });
  return item;
}
// Handling an event includes the microtasks in which Svelte updates the page, but not layout and paint.
async function timed(run: () => void) {
  const start = performance.now();
  run();
  await Promise.resolve();
  await Promise.resolve();
  samples.sync.push(performance.now() - start);
}
const scroller = () => document.querySelector<HTMLElement>(".chat .scroll, .thread .scroll")!;

export const bench = {
  calls,
  errors: [] as string[],
  /** A first visit is only cold if neither chat has been read or drawn before it. */
  untouched() {
    const shared = new Set(rows.c1.filter(i => i.kind === "assistant").map(i => i.text));
    if (rows.t2.some(i => shared.has(i.text))) throw Error("Both chats hold the same message, so one warms up the other");
    if (calls.project_chat || calls.thread_get || document.querySelector(".chat .scroll, .thread .scroll")) throw Error("A chat was open before the first visit");
  },
  settled,
  scroller,
  begin() { for (const list of Object.values(samples)) list.length = 0; recording = true; last = 0; },
  end() { recording = false; return clone(samples); },
  /** Stream a whole reply at a steady rate, whatever the page manages to draw. */
  async stream(thread_id: string, chars: number, size = 40, every = 16) {
    const message_id = `new-${++made}`, turn_id = `turn-${made}`;
    const text = written(chars, made);
    const start = performance.now();
    for (let at = 0, k = 0; at < text.length; at += size, k++) {
      const wait = start + k * every - performance.now();
      if (wait > 0) await pause(wait);
      else if (k % 8 === 0) await pause(0);
      await timed(() => emit({ kind: "delta", thread_id, text: text.slice(at, at + size), message_id, turn_id }));
    }
    const live = document.querySelector(".assistant.live .md");
    const shown = live?.innerHTML.replace(/<!---->/g, "");
    const words = live?.textContent;
    const item = add(thread_id, "assistant", text, { id: message_id, label: "Claude" }, true);
    await timed(() => emit({ kind: "item", thread_id, item }));
    await settled(() => !!document.querySelector(`[data-item="${message_id}"]`) && !document.querySelector(".live"), "the final reply");
    const final = document.querySelector(`[data-item="${message_id}"] .md`)!;
    return { chars: text.length, ms: performance.now() - start, same: shown === final.innerHTML.replace(/<!---->/g, ""), words: words === final.textContent, wrote: shown?.length };
  },
  /** Tool runs: each step starts, reports activity and finishes, as a busy worker does. */
  async tools(thread_id: string, steps: number, every = 16) {
    for (let k = 0; k < steps; k++) {
      let item!: Item;
      await timed(() => { item = add(thread_id, "tool", `cargo test step_${k}`, { status: "running", data: { input: { command: `cargo test step_${k}` } } }); });
      await timed(() => emit({ kind: "activity", thread_id, text: `cargo test step_${k}` }));
      await pause(every);
      Object.assign(item, { status: "ok", data: { input: { command: item.text }, output: "ok" } });
      revision++;
      await timed(() => emit({ kind: "item_updated", thread_id, item }));
      await pause(every);
    }
  },
  /** Council's notes to the coordinator, with the status changes around them. */
  async notes(thread_id: string, n: number, every = 16) {
    for (let k = 0; k < n; k++) {
      await timed(() => add(thread_id, "note", `[Council] Thread 1 "Fix login bug" finished step ${k}`, { label: "Council" }));
      await timed(() => emit({ kind: "status", thread_id, status: "working" }));
      await pause(every);
    }
  },
};
window.bench = bench;
addEventListener("error", e => bench.errors.push(String(e.message)));
addEventListener("unhandledrejection", e => bench.errors.push(String(e.reason)));
