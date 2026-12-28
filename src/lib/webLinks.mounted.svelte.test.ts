// @vitest-environment jsdom
// Links in messages, in the desktop app. The opener is a mock: no browser starts.
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Markdown from "./Markdown.svelte";
import { api, isRemote, type Thread } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";
import { NOT_A_WEB_LINK, webAddress } from "./webLink";

const { invoke } = vi.hoisted(() => {
  (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {};
  return { invoke: vi.fn() };
});
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async () => () => {}) }));

const target = document.createElement("main");
const writeText = vi.fn(async () => {});
const windowOpen = vi.fn();
let shown: ReturnType<typeof mount> | undefined;
const opened = () => invoke.mock.calls.filter(([cmd]) => cmd === "open_web_link").map(([, args]) => args.url);
const link = () => target.querySelector("a")!;
/** Whether the page was kept from following the link itself. */
const send = (e: Event, to: Element = link()) => !to.dispatchEvent(e);
const mouse = (type: string, init: MouseEventInit = {}) => new MouseEvent(type, { bubbles: true, cancelable: true, detail: 1, ...init });
const show = (props: { text: string; streaming?: boolean; projectId?: string; onLinkError?: (m: string) => void }) => {
  shown = mount(Markdown, { target, props });
  flushSync();
};

beforeEach(() => {
  document.body.append(target);
  invoke.mockReset().mockResolvedValue(null);
  writeText.mockClear();
  windowOpen.mockClear();
  vi.stubGlobal("open", windowOpen);
  Object.defineProperty(navigator, "clipboard", { value: { writeText }, configurable: true });
});
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = undefined;
  target.replaceChildren();
  app.error = null;
  projects.threads = {};
  vi.unstubAllGlobals();
});

it("opens a clicked link once in the default browser and copies nothing", () => {
  expect(isRemote).toBe(false);
  show({ text: "See [the **docs**](https://example.com/a?b=1&c=2#part)." });
  const html = target.innerHTML;
  expect(send(mouse("click"), target.querySelector("a strong")!)).toBe(true);
  expect(opened()).toEqual(["https://example.com/a?b=1&c=2#part"]);
  // The second click of a double click.
  expect(send(mouse("click", { detail: 2 }))).toBe(true);
  expect(opened()).toHaveLength(1);
  expect(writeText).not.toHaveBeenCalled();
  expect(windowOpen).not.toHaveBeenCalled();
  expect(target.innerHTML).toBe(html);
});

it("opens with the keyboard and the middle button, not the right one", () => {
  show({ text: "https://example.com/x" });
  // Enter on a focused link arrives as a click without a mouse position.
  expect(send(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))).toBe(false);
  link().click();
  expect(opened()).toHaveLength(1);
  expect(send(new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true }))).toBe(true);
  expect(send(mouse("auxclick", { button: 1 }))).toBe(true);
  expect(opened()).toHaveLength(2);
  expect(send(mouse("auxclick", { button: 2 }))).toBe(false);
  expect(opened()).toHaveLength(2);
});

it("opens nothing while a message is shown, streamed or selected", async () => {
  const props = $state({ text: "Read https://example.com/a", streaming: true });
  shown = mount(Markdown, { target, props });
  flushSync();
  props.text += "bc and [more](https://example.org/)";
  flushSync();
  props.streaming = false;
  flushSync();
  expect(target.querySelectorAll("a")).toHaveLength(2);
  getSelection()!.selectAllChildren(target);
  expect(send(mouse("mousedown"))).toBe(false);
  expect(send(mouse("mouseup"))).toBe(false);
  expect(opened()).toEqual([]);
});

it("says when the browser didn't open", async () => {
  show({ text: "https://example.com/" });
  invoke.mockRejectedValueOnce("Couldn't open the link");
  link().click();
  await vi.waitFor(() => expect(app.error).toBe("Couldn't open the link"));
  expect(writeText).not.toHaveBeenCalled();
});

it("reports to the component that shows its own errors", async () => {
  const onLinkError = vi.fn();
  show({ text: "https://example.com/", onLinkError });
  invoke.mockRejectedValueOnce("Couldn't open the link");
  link().click();
  await vi.waitFor(() => expect(onLinkError).toHaveBeenCalledWith("Couldn't open the link"));
  expect(app.error).toBeNull();
});

it("refuses mail and signed-in addresses with a message", async () => {
  for (const text of ["[x](mailto:a@example.com)", "[x](https://user:pw@example.com/)"]) {
    app.error = null;
    show({ text });
    expect(send(mouse("click"))).toBe(true);
    await vi.waitFor(() => expect(app.error).toBe(NOT_A_WEB_LINK));
    await unmount(shown!);
    shown = undefined;
  }
  expect(opened()).toEqual([]);
  expect(writeText).not.toHaveBeenCalled();
});

it("keeps worker links, page anchors and code copy as they were", async () => {
  projects.threads = { p: [{ id: "w", number: 7, title: "Fix", project_id: "p", kind: "worker" } as Thread] };
  app.view = { kind: "project", id: "p", section: "chat" };
  show({ text: "T7, [part](#part)\n\n```\nhttps://example.com/code\n```", projectId: "p" });
  const [worker, anchor] = target.querySelectorAll("a");
  expect(send(mouse("click"), anchor)).toBe(true);
  expect(send(mouse("auxclick", { button: 1 }), worker)).toBe(false);
  worker.click();
  expect(app.view).toEqual({ kind: "thread", id: "w", projectId: "p" });
  target.querySelector<HTMLButtonElement>("button.codecopy")!.click();
  expect(writeText).toHaveBeenCalledWith("https://example.com/code");
  expect(opened()).toEqual([]);
  app.view = { kind: "ask" };
});

it("lets only plain web addresses through", async () => {
  for (const bad of ["", "example.com", "//example.com/x", "/etc/passwd", "file:///etc/passwd", "javascript:alert(1)", "data:text/html,x",
    "mailto:a@example.com", "ftp://example.com/", "council-visual://localhost/x", "https://", "https:///etc/passwd", "https:/example.com",
    "https:example.com", "https://?q", "https://:443/", "https:\\\\example.com", "https://user@example.com/", "https://user:pw@example.com/",
    "https://@example.com/", "https://:@example.com/", "https://exa\nmple.com/", " https://example.com/", "https://example.com/a b",
    "https://example.com/\0", "https://example.com/\u007f", "https://example.com/\u0085", "https://example.com:99999/", "https://[::1/"]) {
    expect(webAddress(bad), JSON.stringify(bad)).toBeNull();
    await expect(api.openWebLink(bad)).rejects.toBe(NOT_A_WEB_LINK);
  }
  expect(invoke).not.toHaveBeenCalled();
  for (const same of ["https://example.com/a?b=1&c=%20d#e/f?g", "http://localhost:3000/", "https://[::1]:8080/x", "https://example.com/@user?m=a@b.c"])
    expect(webAddress(same)).toBe(same);
  expect(webAddress("HTTPS://Example.com?q=1#top")).toBe("https://example.com/?q=1#top");
});

it("leaves the GitHub and Claude links to their own strict commands", async () => {
  await api.openGithub("https://github.com/a/b");
  await api.openClaudeCloud("session_12345678");
  await expect(api.openClaudeCloud("https://evil.test")).rejects.toThrow("Invalid Claude session");
  expect(invoke.mock.calls.map(([cmd]) => cmd)).toEqual(["open_github", "open_claude_cloud"]);
});
