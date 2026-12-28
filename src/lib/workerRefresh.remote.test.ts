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
