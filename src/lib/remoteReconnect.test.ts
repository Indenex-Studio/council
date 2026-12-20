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

it("only reads scoped images from the paired origin without following redirects or falling back on denial", async () => {
  vi.stubEnv("DEV", false);
  const id = "c56b4fbc-6ced-4d40-853f-9839b7114932";
  const scope = { kind: "item", projectId: "P", threadId: "W", itemId: "row" } as const;
  const signal = new AbortController().signal;
  const gif = Uint8Array.from(atob("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAkQBADs="), c => c.charCodeAt(0));
  const fetchImage = vi.fn().mockResolvedValueOnce({ ok: true, status: 200, arrayBuffer: async () => gif.buffer })
    .mockResolvedValueOnce({ ok: false, status: 404 });
  vi.stubGlobal("fetch", fetchImage);
  try {
    const { api } = await import("./api.svelte");
    for (const invalid of ["https://example.invalid/x", "../file", id + "%2F..", id + "#x"]) {
      await expect(api.chatImageRead(invalid, scope, signal)).rejects.toThrow();
    }
    expect(fetchImage).not.toHaveBeenCalled();
    expect((await api.chatImageRead(id, scope, signal)).type).toBe("image/gif");
    expect(fetchImage).toHaveBeenCalledExactlyOnceWith("/api/chat-image", {
      method: "POST", mode: "same-origin", redirect: "error", cache: "no-store", signal,
      headers: { "content-type": "application/json", "x-council": "1" }, body: JSON.stringify({ id, scope }),
    });
    await expect(api.chatImageRead(id, { ...scope, projectId: "foreign" }, signal)).rejects.toThrow("Image unavailable");
    expect(fetchImage).toHaveBeenCalledTimes(2);
  } finally { vi.unstubAllGlobals(); vi.unstubAllEnvs(); }
});

it("sends a synthetic paste from a mounted Remote coordinator without host clipboard access", async () => {
  vi.stubEnv("DEV", false);
  vi.stubGlobal("EventSource", class extends EventTarget {});
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  const calls: [string, Record<string, unknown>][] = [];
  const replies: Record<string, unknown> = {
    project_chat: {
      coordinator: { id: "C", project_id: "P", account_id: "a", status: "idle" },
      items: [], decisions: [],
    },
    chat_image_add: "remote-shot",
  };
  vi.stubGlobal("fetch", async (url: string, req: RequestInit) => {
    const cmd = url.split("/").pop()!;
    calls.push([cmd, JSON.parse(String(req.body))]);
    return { status: 200, json: async () => ({ ok: replies[cmd] ?? null }) };
  });
  const { mount, unmount } = await import("svelte");
  const { default: ProjectChat } = await import("../views/ProjectChat.svelte");
  const target = document.body.appendChild(document.createElement("main"));
  const project = { id: "P", coordinator_account_id: "a", reviewer_account_id: null } as import("./api.svelte").Project;
  const component = mount(ProjectChat, { target, props: { project } });
  try {
    await vi.waitFor(() => expect(target.querySelector<HTMLButtonElement>(".attach")?.disabled).toBe(false));
    const field = target.querySelector("textarea")!;
    field.focus();
    const event = new Event("paste", { bubbles: true, cancelable: true });
    const file = new File(["fixture"], "shot.png", { type: "image/png" });
    Object.defineProperty(event, "clipboardData", { value: { files: [file] } });
    field.dispatchEvent(event);
    await vi.waitFor(() => expect(target.querySelector('img[alt="To send"]')).toBeTruthy());
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await vi.waitFor(() => expect(calls.filter(([cmd]) => cmd === "project_chat_send")).toEqual([
      ["project_chat_send", { projectId: "P", text: "", images: ["remote-shot"], expectedSeats: ["a", null, false], sendId: expect.any(String) }],
    ]));
    expect(calls.filter(([cmd]) => cmd.includes("image"))).toEqual([
      ["chat_image_add", { data: "data:image/png;base64,Zml4dHVyZQ==" }],
    ]);
  } finally {
    await unmount(component);
    target.remove();
    vi.unstubAllGlobals();
    vi.unstubAllEnvs();
  }
});
