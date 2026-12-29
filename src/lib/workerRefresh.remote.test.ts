// @vitest-environment jsdom
// The worker list over the real Remote transport: what the server answers, not what a mock says it did.
import { expect, it, vi } from "vitest";
import type { ThreadEvent } from "./api.svelte";

it("stops asking after a 401 and reads again once Remote works and reconnects", async () => {
  vi.stubEnv("DEV", false);
  vi.useFakeTimers();
  let source!: EventSource;
  vi.stubGlobal("EventSource", class {
    static CLOSED = 2;
    readyState = 1;
    constructor() { source = this as unknown as EventSource; }
    addEventListener() {}
  });
  let paired = true, reads = 0;
  const worker = { thread: { id: "w", project_id: "p", generation: 1, account_id: "a", kind: "worker", status: "working" } };
  vi.stubGlobal("fetch", async (url: string) => {
    if (url.endsWith("/workers_list")) reads++;
    return paired ? Response.json({ ok: url.endsWith("/workers_list") ? [structuredClone(worker)] : [] }) : new Response("", { status: 401 });
  });
  try {
    const { projects } = await import("./projects.svelte");
    const { remoteState } = await import("./api.svelte");
    await projects.init();
    source.onopen!(new Event("open"));
    expect(projects.workers).toHaveLength(1);
    reads = 0;
    paired = false;
    worker.thread.status = "failed";
    const event: ThreadEvent = { thread_id: "w", project_id: "p", generation: 1, account_id: "a", thread_kind: "worker", kind: "status", status: "failed" };
    const send = () => source.onmessage!({ data: JSON.stringify({ name: "thread-event", payload: event }) } as MessageEvent);
    send();
    await vi.advanceTimersByTimeAsync(600_000);
    send();
    await vi.advanceTimersByTimeAsync(600_000);
    expect(remoteState.unpaired).toBe(true);
    expect(reads).toBe(1);
    paired = true;
    source.onerror!(new Event("error"));
    source.onopen!(new Event("open"));
    await vi.advanceTimersByTimeAsync(0);
    expect(reads).toBe(2);
    expect(projects.workers[0].thread.status).toBe("failed");
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});

it.each(["no answer", "a reply that stops halfway"])("ends its lost requests on every reconnect and shows the last update (%s)", async how => {
  vi.resetModules();
  vi.stubEnv("DEV", false);
  vi.useFakeTimers();
  let source!: EventSource;
  vi.stubGlobal("EventSource", class {
    static CLOSED = 2;
    readyState = 1;
    constructor() { source = this as unknown as EventSource; }
    addEventListener() {}
  });
  const worker = { thread: { id: "w", project_id: "p", generation: 1, account_id: "a", kind: "worker", status: "working" } };
  let lost = false, open = 0, peak = 0, reads = 0;
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (!url.endsWith("/workers_list")) return Response.json({ ok: [] });
    reads++;
    if (!lost) return Response.json({ ok: [structuredClone(worker)] });
    peak = Math.max(peak, ++open);
    const ended = new Promise<never>((_, reject) => init.signal!.addEventListener("abort", () => { open--; reject(init.signal!.reason); }));
    return how === "no answer" ? ended : { status: 200, json: () => ended } as unknown as Response;
  });
  try {
    const { projects } = await import("./projects.svelte");
    const { remoteState } = await import("./api.svelte");
    await projects.init();
    source.onopen!(new Event("open"));
    const drop = () => { source.onerror!(new Event("error")); source.onopen!(new Event("open")); };
    const send = (status: "failed" | "waiting_for_you") => {
      worker.thread.status = status;
      const event: ThreadEvent = { thread_id: "w", project_id: "p", generation: 1, account_id: "a", thread_kind: "worker", kind: "status", status };
      source.onmessage!({ data: JSON.stringify({ name: "thread-event", payload: event }) } as MessageEvent);
    };
    lost = true;
    for (let i = 0; i < 10; i++) {
      send("failed");
      await vi.advanceTimersByTimeAsync(20_000);
      expect(open).toBeGreaterThan(1);
      drop();
      await vi.advanceTimersByTimeAsync(0);
      // The new one, and the oldest until its time is up.
      expect(open).toBeLessThanOrEqual(2);
    }
    expect(peak).toBeLessThanOrEqual(4);
    // Giving a request up isn't a lost connection.
    expect(remoteState.offline).toBe(false);
    send("waiting_for_you");
    await vi.advanceTimersByTimeAsync(300);
    lost = false;
    reads = 0;
    drop();
    await vi.advanceTimersByTimeAsync(0);
    expect(open).toBe(0);
    expect(reads).toBe(1);
    expect(projects.workers[0].thread.status).toBe("waiting_for_you");
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});

it("shows what changed while Remote was away for a moment, when nothing was being read", async () => {
  vi.resetModules();
  vi.stubEnv("DEV", false);
  vi.useFakeTimers();
  let source!: EventSource;
  vi.stubGlobal("EventSource", class {
    static CLOSED = 2;
    readyState = 1;
    constructor() { source = this as unknown as EventSource; }
    addEventListener() {}
  });
  const workers = ["one", "two"].map(p => ({ thread: { id: `w-${p}`, project_id: p, generation: 1, account_id: "a", kind: "worker", status: "working" } }));
  let reads = 0;
  vi.stubGlobal("fetch", async (url: string) => {
    if (!url.endsWith("/workers_list")) return Response.json({ ok: [] });
    reads++;
    return Response.json({ ok: structuredClone(workers) });
  });
  try {
    const { projects } = await import("./projects.svelte");
    await projects.init();
    source.onopen!(new Event("open"));
    await vi.advanceTimersByTimeAsync(60_000);
    reads = 0;
    source.onerror!(new Event("error"));
    workers[0].thread.status = "waiting_for_you";
    await vi.advanceTimersByTimeAsync(3000);
    source.onopen!(new Event("open"));
    await vi.advanceTimersByTimeAsync(0);
    expect(reads).toBe(1);
    expect(projects.workers.map(w => [w.thread.project_id, w.thread.status])).toEqual([["one", "waiting_for_you"], ["two", "working"]]);
    await vi.advanceTimersByTimeAsync(3_600_000);
    expect(reads).toBe(1);
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});
