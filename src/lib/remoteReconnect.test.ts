// @vitest-environment jsdom
import { expect, it, vi } from "vitest";

it("signals one short Remote outage without reloading or opening a second stream", async () => {
  vi.stubEnv("DEV", false);
  vi.useFakeTimers();
  const sources: EventSource[] = [];
  vi.stubGlobal("EventSource", class extends EventTarget {
    static CLOSED = 2;
    readyState = 1;
    constructor() {
      super();
      sources.push(this as unknown as EventSource);
    }
  });
  try {
    const { onEvent, remoteState } = await import("./api.svelte");
    const recovered = vi.fn();
    const off = await onEvent("remote-reconnected", recovered);
    const source = sources[0];
    source.onopen!(new Event("open"));
    expect(recovered).not.toHaveBeenCalled();
    source.onerror!(new Event("error"));
    expect(remoteState.offline).toBe(true);
    await vi.advanceTimersByTimeAsync(3000);
    source.onopen!(new Event("open"));
    source.onopen!(new Event("open"));
    expect(remoteState.offline).toBe(false);
    expect(recovered).toHaveBeenCalledTimes(1);
    expect(sources).toHaveLength(1);
    off();
  } finally {
    vi.useRealTimers();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});
