// @vitest-environment jsdom
// The whole app, mounted: preview requests made in Focus, and one Escape per open layer.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, tick, unmount } from "svelte";
import App from "../App.svelte";
import { api } from "./api.svelte";
import { artifacts } from "./artifacts.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";
import { layout } from "./remote.svelte";
import { dictation } from "./voice.svelte";

let shell: ReturnType<typeof mount>;
const $ = <T extends HTMLElement = HTMLElement>(css: string) => document.querySelector<T>(css);
const focused = () => !!$(".shell.focused");
const composer = () => $<HTMLTextAreaElement>("main .composer textarea")!;
const mic = () => $<HTMLButtonElement>("main .composer .mic")!;
const byText = (css: string, text: string) =>
  [...document.querySelectorAll<HTMLButtonElement>(css)].find(b => b.textContent!.includes(text))!;

async function settle() {
  flushSync();
  await tick();
  await tick();
}
async function press(k: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...init });
  document.activeElement!.dispatchEvent(event);
  await settle();
  return event;
}
/** A real click moves the keyboard focus to the button first; jsdom's doesn't. */
async function click(b: HTMLElement) {
  b.focus();
  b.click();
  await settle();
}
const enterFocus = () => click(byText('nav[aria-label="Workspace"] button', "Focus"));
const recording = () => vi.waitFor(() => expect(dictation.state).toBe("recording"));
async function openIndex() {
  await click(byText("main button", "Index"));
  expect(document.activeElement?.getAttribute("aria-label")).toBe("Search this chat");
}

beforeEach(async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  vi.stubGlobal("matchMedia", () => ({ matches: false, addEventListener() {} }));
  // jsdom has no inert. Reflect it as browsers do.
  Object.defineProperty(HTMLElement.prototype, "inert", {
    configurable: true,
    get(this: HTMLElement) { return this.hasAttribute("inert"); },
    set(this: HTMLElement, on: boolean) { this.toggleAttribute("inert", on); },
  });
  vi.stubGlobal("AudioContext", class {
    sampleRate = 16000;
    createMediaStreamSource() { return { connect() {} }; }
    createScriptProcessor() { return { connect() {} }; }
    close() {}
  });
  Object.defineProperty(navigator, "mediaDevices", {
    configurable: true, value: { getUserMedia: async () => ({ getTracks: () => [] }) },
  });
  vi.spyOn(api, "voiceArm").mockResolvedValue(undefined);
  vi.spyOn(app, "load").mockResolvedValue();
  projects.list = await api.projectsList();
  await projects.loadWorkers();
  if (!(await api.artifactsList(null)).length) for (const title of ["First page", "Second page"])
    await api.artifactCreate({ title, kind: "md", lang: null, content: title, message_id: null });
  app.view = { kind: "project", id: "p1", section: "chat" };
  app.rightOpen = false;
  app.rightTab = "workers";
  artifacts.openId = null;
  shell = mount(App, { target: document.body });
  await settle();
  await vi.waitFor(() => expect(composer()).toBeTruthy());
  await vi.waitFor(() => expect(artifacts.list).toHaveLength(2));
});

afterEach(async () => {
  dictation.cancel();
  await unmount(shell);
  Reflect.deleteProperty(navigator, "mediaDevices");
  Reflect.deleteProperty(HTMLElement.prototype, "inert");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  app.switcherOpen = layout.narrow = layout.navOpen = false;
});

it("hides an open preview in Focus and shows it for every request, the same artifact included", async () => {
  const [first, second] = artifacts.list;
  artifacts.show(first.id);
  await settle();
  expect($(".pane")).toBeTruthy();
  for (const id of [first.id, first.id, second.id]) {
    await enterFocus();
    expect(focused()).toBe(true);
    expect($(".pane")).toBeNull();
    artifacts.show(id);
    await settle();
    expect(focused()).toBe(false);
    expect($(".pane")).toBeTruthy();
    expect(artifacts.openId).toBe(id);
  }
});

it("shows the open preview again when it is picked in the quick switcher from Focus", async () => {
  const [{ id, title }] = artifacts.list;
  artifacts.show(id);
  await settle();
  await enterFocus();
  expect(focused()).toBe(true);
  await press("k", { ctrlKey: true });
  await click(byText('[role="listbox"] button', title));
  expect(app.switcherOpen).toBe(false);
  expect(focused()).toBe(false);
  expect($(".pane")).toBeTruthy();
});

it("stays in Focus when the window width brings a hidden preview back", async () => {
  artifacts.show(artifacts.list[0].id);
  await settle();
  await enterFocus();
  layout.narrow = true;
  await settle();
  layout.narrow = false;
  await settle();
  expect(app.rightOpen).toBe(true);
  expect(focused()).toBe(true);
  expect($(".pane")).toBeNull();
});

it.each(["search field", "composer"])("closes the chat index before Focus, with the keyboard in the %s", async where => {
  await enterFocus();
  await openIndex();
  if (where === "composer") composer().focus();
  await press("Escape");
  expect($(".cindex")).toBeNull();
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(byText("main button", "Index"));
  await press("Escape");
  expect(focused()).toBe(false);
});

it("gives the composer back after an index opened with Ctrl+F", async () => {
  await enterFocus();
  composer().focus();
  await press("f", { ctrlKey: true });
  expect($(".cindex")).toBeTruthy();
  await press("Escape");
  expect($(".cindex")).toBeNull();
  expect(document.activeElement).toBe(composer());
  expect(focused()).toBe(true);
});

it.each(["button", "shortcut"])("cancels dictation started with the %s before leaving Focus", async how => {
  await enterFocus();
  const opener = how === "button" ? mic() : composer();
  if (how === "button") await click(opener);
  else {
    opener.focus();
    await press(" ", { ctrlKey: true, shiftKey: true, code: "Space" });
  }
  await recording();
  byText('nav[aria-label="Workspace"] button', "Focus").focus();
  await press("Escape");
  expect(dictation.state).toBe("idle");
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(opener);
  await press("Escape");
  expect(focused()).toBe(false);
});

it("closes the full-size image before Focus", async () => {
  const threadGet = api.threadGet;
  vi.spyOn(api, "threadGet").mockImplementation(async (...args) => {
    const view = await threadGet(...args);
    const image = { ...view.items[0], id: "image", kind: "image" as const, text: "Mock-up", data: { visual: "v1", mime: "image/png" } };
    return { ...view, items: [...view.items, image] };
  });
  app.view = { kind: "thread", id: "t1", projectId: "p1" };
  await vi.waitFor(() => expect($("main .imgitem .thumb")).toBeTruthy());
  await enterFocus();
  const thumb = $("main .imgitem .thumb")!;
  await click(thumb);
  expect($(".lightbox")).toBeTruthy();
  $(".lightbox .close")!.focus();
  await press("Escape");
  expect($(".lightbox")).toBeNull();
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(thumb);
  await press("Escape");
  expect(focused()).toBe(false);
});

it("closes the Recent list before the thread rail", async () => {
  layout.narrow = true;
  await settle();
  await click($('button[aria-label="Threads and settings"]')!);
  const recent = byText(".sidebar button", "Recent");
  await click(recent);
  expect($(".sidebar .menu")).toBeTruthy();
  $(".sidebar .menu button")?.focus();
  await press("Escape");
  expect($(".sidebar .menu")).toBeNull();
  expect(layout.navOpen).toBe(true);
  expect(document.activeElement).toBe(recent);
  await press("Escape");
  expect(layout.navOpen).toBe(false);
});

it("closes stacked layers one at a time, newest first", async () => {
  await enterFocus();
  await openIndex();
  await click(mic());
  await recording();
  await press("k", { ctrlKey: true });
  const open = () => [app.switcherOpen, dictation.state === "recording", !!$(".cindex"), focused()];
  expect(open()).toEqual([true, true, true, true]);
  await press("Escape");
  expect(open()).toEqual([false, true, true, true]);
  await press("Escape");
  expect(open()).toEqual([false, false, true, true]);
  await press("Escape");
  expect(open()).toEqual([false, false, false, true]);
  await press("Escape");
  expect(open()).toEqual([false, false, false, false]);
});

it("closes a rail that covers the chat index before the index", async () => {
  await openIndex();
  layout.narrow = true;
  await settle();
  await click($('button[aria-label="Activity"]')!);
  expect($(".pane")).toBeTruthy();
  await press("Escape");
  expect($(".pane")).toBeNull();
  expect($(".cindex")).toBeTruthy();
  await press("Escape");
  expect($(".cindex")).toBeNull();
});

it("leaves Escape to the project picker while dictation goes on", async () => {
  await click(mic());
  await recording();
  const summary = $("details.sidebar summary")!;
  await click(summary);
  $<HTMLDetailsElement>("details.sidebar")!.open = true;
  await press("Escape");
  expect($("details.sidebar[open]")).toBeNull();
  expect(dictation.state).toBe("recording");
  await press("Escape");
  expect(dictation.state).toBe("idle");
});

it("leaves Escape to a dialog, except for dictation started inside it", async () => {
  await enterFocus();
  await openIndex();
  const dialog = document.body.appendChild(document.createElement("dialog"));
  try {
    dialog.setAttribute("open", "");
    const field = dialog.appendChild(document.createElement("textarea"));
    field.focus();
    expect((await press("Escape")).defaultPrevented).toBe(false);
    expect($(".cindex")).toBeTruthy();
    await press(" ", { ctrlKey: true, shiftKey: true, code: "Space" });
    await recording();
    expect((await press("Escape")).defaultPrevented).toBe(true);
    expect(dictation.state).toBe("idle");
    expect($(".cindex")).toBeTruthy();
    expect(focused()).toBe(true);
  } finally {
    dialog.remove();
  }
});

it("leaves Focus alone when a component handled Escape itself", async () => {
  await enterFocus();
  composer().focus();
  composer().addEventListener("keydown", e => e.preventDefault(), { once: true });
  await press("Escape");
  expect(focused()).toBe(true);
  await press("Escape");
  expect(focused()).toBe(false);
});

/** A microphone that answers only when told to. The step is what the start is waiting for. */
function slowMic(step: "service" | "permission") {
  let answer!: () => void;
  const stop = vi.fn();
  const opened = vi.fn();
  const answered = new Promise<void>(resolve => { answer = resolve; });
  if (step === "service") vi.mocked(api.voiceArm).mockReturnValue(answered);
  const getUserMedia = async () => {
    opened();
    if (step === "permission") await answered;
    return { getTracks: () => [{ stop }] };
  };
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: { getUserMedia } });
  return {
    stop, opened,
    async answer() {
      answer();
      await new Promise(resolve => setTimeout(resolve));
      await settle();
    },
  };
}
const dictate = () => press(" ", { ctrlKey: true, shiftKey: true, code: "Space" });

it.each([
  ["service", "button"], ["service", "shortcut"], ["permission", "button"], ["permission", "shortcut"],
] as const)("cancels dictation still waiting for the %s, started with the %s", async (step, how) => {
  const slow = slowMic(step);
  await enterFocus();
  const opener = how === "button" ? mic() : composer();
  if (how === "button") await click(opener);
  else {
    opener.focus();
    await dictate();
  }
  if (step === "permission") await vi.waitFor(() => expect(slow.opened).toHaveBeenCalled());
  expect(dictation.state).toBe("idle");
  byText('nav[aria-label="Workspace"] button', "Focus").focus();
  await press("Escape");
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(opener);
  expect(dictation.owner).toBeNull();
  await slow.answer();
  expect(dictation.state).toBe("idle");
  // Never asked for, or let go at once: the microphone must not stay on.
  expect(slow.opened).toHaveBeenCalledTimes(step === "service" ? 0 : 1);
  expect(slow.stop).toHaveBeenCalledTimes(step === "service" ? 0 : 1);
  await press("Escape");
  expect(focused()).toBe(false);
});

it("keeps a newer quick switcher on top when the microphone answers late", async () => {
  const slow = slowMic("permission");
  await enterFocus();
  await click(mic());
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(true);
  await slow.answer();
  expect(dictation.state).toBe("recording");
  await press("Escape");
  expect(app.switcherOpen).toBe(false);
  expect(dictation.state).toBe("recording");
  await press("Escape");
  expect(dictation.state).toBe("idle");
  expect(focused()).toBe(true);
  await press("Escape");
  expect(focused()).toBe(false);
});

it.each(["refused", "asked for twice"])("leaves nothing for Escape to close after a microphone was %s", async how => {
  await enterFocus();
  composer().focus();
  if (how === "refused") {
    vi.mocked(api.voiceArm).mockRejectedValue(new Error("NotAllowed"));
    await dictate();
    await vi.waitFor(() => expect(dictation.error).toBe("Microphone access was refused."));
  } else {
    slowMic("permission");
    await dictate();
    await dictate();
    await press("Escape");
    expect(focused()).toBe(true);
  }
  await press("Escape");
  expect(focused()).toBe(false);
});

it("lets the focused control use Escape before any layer", async () => {
  await enterFocus();
  await openIndex();
  composer().focus();
  composer().addEventListener("keydown", e => e.preventDefault(), { once: true });
  await press("Escape");
  expect($(".cindex")).toBeTruthy();
  expect(focused()).toBe(true);
  const later = vi.fn();
  window.addEventListener("keydown", later);
  try {
    await press("Escape");
    expect($(".cindex")).toBeNull();
    expect(later).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", later);
  }
});

it("does not open the chat index behind a full-size image", async () => {
  const projectChat = api.projectChat;
  vi.spyOn(api, "projectChat").mockImplementation(async (...args) => {
    const view = await projectChat(...args);
    return { ...view, unchanged: false, revision: "image", decisions: [{ ...view.decisions[0], images: ["v1"] }] };
  });
  app.view = { kind: "ask" };
  await settle();
  app.view = { kind: "project", id: "p1", section: "chat" };
  await vi.waitFor(() => expect($("main .decision .thumb")).toBeTruthy());
  await enterFocus();
  const thumb = $("main .decision .thumb")!;
  await click(thumb);
  expect($(".lightbox")).toBeTruthy();
  await press("f", { ctrlKey: true });
  expect($(".cindex")).toBeNull();
  await press("Escape");
  expect($(".lightbox")).toBeNull();
  expect(document.activeElement).toBe(thumb);
  expect(focused()).toBe(true);
  await press("f", { ctrlKey: true });
  expect($(".cindex")).toBeTruthy();
});

it.each(["inside the dialog", "on the page"])("does not open the chat index behind a dialog, with the keyboard focus %s", async where => {
  const dialog = document.body.appendChild(document.createElement("dialog"));
  try {
    dialog.setAttribute("open", "");
    if (where === "on the page") (document.activeElement as HTMLElement).blur();
    else dialog.appendChild(document.createElement("textarea")).focus();
    await press("f", { ctrlKey: true });
    expect($(".cindex")).toBeNull();
  } finally {
    dialog.remove();
  }
  await press("f", { ctrlKey: true });
  expect($(".cindex")).toBeTruthy();
});

it("does not open the chat index behind the quick switcher", async () => {
  await press("k", { ctrlKey: true });
  await press("f", { ctrlKey: true });
  expect($(".cindex")).toBeNull();
  expect(app.switcherOpen).toBe(true);
});

const menuOpen = () => !!$("main .menu-wrap .menu");
const more = () => $('main [aria-label="More"]')!;

it("closes More before the chat index under it, then Focus", async () => {
  await enterFocus();
  await openIndex();
  await click(more());
  const open = () => [menuOpen(), !!$(".cindex"), focused()];
  expect(open()).toEqual([true, true, true]);
  $("main .menu-wrap .menu button:not(:disabled)")!.focus();
  await press("Escape");
  expect(open()).toEqual([false, true, true]);
  expect(document.activeElement).toBe(more());
  await press("Escape");
  expect(open()).toEqual([false, false, true]);
  await press("Escape");
  expect(open()).toEqual([false, false, false]);
});

it("does not leave More open over a chat index opened with Ctrl+F", async () => {
  await enterFocus();
  await click(more());
  $("main .menu-wrap .menu button:not(:disabled)")!.focus();
  await press("f", { ctrlKey: true });
  expect(menuOpen()).toBe(false);
  expect($(".cindex")).toBeTruthy();
  await press("Escape");
  expect($(".cindex")).toBeNull();
  expect(document.activeElement).toBe(byText("main button", "Index"));
  expect(focused()).toBe(true);
});

it("closes More before the issue picker it opened", async () => {
  vi.spyOn(api, "githubIssues").mockResolvedValue([]);
  app.settings = { ...(await api.settingsGet()), github_enabled: true };
  projects.list = projects.list.map(p => p.id === "p1" ? { ...p, github_repo: "example/game" } : p);
  await settle();
  await enterFocus();
  await click(more());
  await click(byText("main .menu-wrap .menu button", "GitHub issue"));
  expect($("main .picker")).toBeTruthy();
  await click(more());
  const open = () => [menuOpen(), !!$("main .picker"), focused()];
  expect(open()).toEqual([true, true, true]);
  for (const left of [[false, true, true], [false, false, true]]) {
    await press("Escape");
    expect(open()).toEqual(left);
    expect(document.activeElement).toBe(more());
  }
  await press("Escape");
  expect(focused()).toBe(false);
});

async function openAccounts() {
  app.accounts = await api.accountsList();
  app.settings = await api.settingsGet();
  app.view = { kind: "settings" };
  await settle();
  await click(byText(".settings nav button", "Accounts"));
  await vi.waitFor(() => expect(byText(".settings button", "Rename")).toBeTruthy());
}
const nameField = () => $<HTMLInputElement>('.settings [aria-label="Account name"]');
async function startRename(text: string) {
  await click(byText(".settings button", "Rename"));
  nameField()!.focus();
  nameField()!.value = text;
  nameField()!.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
}

it.each(["recording", "still starting"])("cancels dictation in an account name, %s, and keeps the unsaved name", async phase => {
  const renamed = vi.spyOn(api, "accountRename");
  if (phase === "still starting") slowMic("permission");
  await openAccounts();
  await startRename("Unsaved name");
  const field = nameField()!;
  await dictate();
  if (phase === "recording") await recording();
  expect(dictation.owner).toBe("shortcut");
  await press("Escape");
  expect(dictation.owner).toBeNull();
  expect(nameField()).toBe(field);
  expect(field.value).toBe("Unsaved name");
  expect(document.activeElement).toBe(field);
  await press("Escape");
  expect(nameField()).toBeNull();
  expect(document.activeElement).toBe(byText(".settings button", "Rename"));
  expect(renamed).not.toHaveBeenCalled();
});

it("cancels a rename before the dictation that was already running", async () => {
  await openAccounts();
  const other = $<HTMLInputElement>('.settings .add input[type="text"]')!;
  other.focus();
  await dictate();
  await recording();
  await startRename("Unsaved name");
  await press("Escape");
  expect(nameField()).toBeNull();
  expect(dictation.state).toBe("recording");
  expect(document.activeElement).toBe(byText(".settings button", "Rename"));
  await press("Escape");
  expect(dictation.state).toBe("idle");
  expect(document.activeElement).toBe(other);
});

it("forgets a rename whose field has gone", async () => {
  await openAccounts();
  await startRename("Unsaved name");
  await enterFocus();
  expect(focused()).toBe(true);
  await press("Escape");
  expect(focused()).toBe(false);
});

it("does not open the quick switcher behind a full-size image", async () => {
  app.view = { kind: "thread", id: "t1", projectId: "p1" };
  const threadGet = api.threadGet;
  vi.spyOn(api, "threadGet").mockImplementation(async (...args) => {
    const view = await threadGet(...args);
    const image = { ...view.items[0], id: "image", kind: "image" as const, text: "Mock-up", data: { visual: "v1", mime: "image/png" } };
    return { ...view, items: [...view.items, image] };
  });
  await vi.waitFor(() => expect($("main .imgitem .thumb")).toBeTruthy());
  await enterFocus();
  const thumb = $("main .imgitem .thumb")!;
  await click(thumb);
  expect((await press("k", { ctrlKey: true })).defaultPrevented).toBe(true);
  expect(app.switcherOpen).toBe(false);
  await press("Escape");
  expect($(".lightbox")).toBeNull();
  expect(focused()).toBe(true);
  expect(document.activeElement).toBe(thumb);
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(true);
});

it("does not open the quick switcher behind a dialog, which keeps its Escape", async () => {
  await enterFocus();
  const dialog = document.body.appendChild(document.createElement("dialog"));
  try {
    dialog.setAttribute("open", "");
    dialog.appendChild(document.createElement("button")).focus();
    await press("k", { ctrlKey: true });
    expect(app.switcherOpen).toBe(false);
    expect((await press("Escape")).defaultPrevented).toBe(false);
    expect(focused()).toBe(true);
  } finally {
    dialog.remove();
  }
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(true);
  await press("k", { ctrlKey: true });
  expect(app.switcherOpen).toBe(false);
});
