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

it("uploads from the Remote client and passes only image IDs on every send", async () => {
  vi.stubEnv("DEV", false);
  const calls: [string, Record<string, unknown>][] = [];
  vi.stubGlobal("fetch", async (url: string, req: RequestInit) => {
    calls.push([url, JSON.parse(String(req.body))]);
    return { status: 200, json: async () => ({ ok: "image-id" }) };
  });
  try {
    const { api, visualUrl } = await import("./api.svelte");
    expect(api.clipboardImage).toBeUndefined();
    const images = [await api.chatImageAdd("data:image/png;base64,fixture")];
    await api.askSend(null, "", ["a"], images, "ask-id");
    await api.groupPost("g", "", "p", 2, images, "group-id");
    await api.threadSend("w", "caption", images, "a", "thread-id");
    await api.projectChatSend("p", "", images, ["a", null, false], "project-id");
    await api.threadSend("w", "text");
    expect(calls).toEqual([
      ["/api/invoke/chat_image_add", { data: "data:image/png;base64,fixture" }],
      ["/api/invoke/ask_send", { sendId: "ask-id", chatId: null, prompt: "", accountIds: ["a"], images: ["image-id"] }],
      ["/api/invoke/group_post", { sendId: "group-id", chatId: "g", text: "", expectedProject: "p", expectedGeneration: 2, images: ["image-id"] }],
      ["/api/invoke/thread_send", { id: "w", sendId: "thread-id", text: "caption", expectedAccount: "a", images: ["image-id"] }],
      ["/api/invoke/project_chat_send", { sendId: "project-id", projectId: "p", text: "", images: ["image-id"], expectedSeats: ["a", null, false] }],
      ["/api/invoke/thread_send", { id: "w", text: "text" }],
    ]);
    expect(visualUrl(images[0])).toBe("/api/visual/image-id");
  } finally {
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});
