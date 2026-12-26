// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import DecisionCard from "./DecisionCard.svelte";
import Markdown from "./Markdown.svelte";
import ThreadText from "./ThreadText.svelte";
import type { Decision, Thread } from "./api.svelte";
import { projects } from "./projects.svelte";
import { app } from "./state.svelte";
import { threadParts } from "./threadLinks";

const worker = (id: string, number: number, title: string, project_id = "p") =>
  ({ id, number, title, project_id, kind: "worker" }) as Thread;
const target = document.createElement("main");
let shown: ReturnType<typeof mount> | undefined;
const links = () => [...target.querySelectorAll<HTMLAnchorElement>("a.thread-link")];
const names = () => links().map((a) => a.textContent);

beforeEach(() => {
  document.body.append(target);
  projects.threads = {
    p: [worker("runner", 323, "CI <b>runner</b> \"cloud\""), worker("land", 376, "Prepaid land")],
    other: [worker("elsewhere", 387, "Caves", "other")],
  };
  app.view = { kind: "project", id: "p", section: "chat" };
});
afterEach(async () => {
  if (shown) await unmount(shown);
  shown = undefined;
  target.replaceChildren();
  projects.threads = {};
  app.view = { kind: "ask" };
});
const markdown = (text: string, projectId: string | null = "p") => {
  shown = mount(Markdown, { target, props: { text, projectId } });
  flushSync();
};

it("finds the ways a message names threads and keeps the text whole", () => {
  const found = (text: string) => {
    const parts = threadParts(text);
    expect(parts.map((p) => p.text).join("")).toBe(text);
    return parts.filter((p) => p.number !== undefined).map((p) => [p.text, p.number]);
  };
  expect(found("The CI runner (T323), T376's fix and T1/T2.")).toEqual([["T323", 323], ["T376", 376], ["T1", 1], ["T2", 2]]);
  expect(found("Thread 323 \"x\" waits on thread #4.")).toEqual([["Thread 323", 323], ["thread #4", 4]]);
  expect(found("mark threads 323, 376 and 387 done")).toEqual([["323", 323], ["376", 376], ["387", 387]]);
  for (const no of ["t12", "AT12", "T12b", "T12.5", "T12-old", "hw-T12", "#T12", "threading 3", "thread 3.5", "T", "12", "https://x.y/T1", "https://x.y/?t=T1", "src/T1.rs", "docs/T1/T2"])
    expect(found(no), no).toEqual([]);
});

it("opens the worker's thread from a coordinator message", () => {
  markdown("- **CI runner (T323):** stuck, see `T376`\n- T387 and T999 aren't in this project");
  expect(names()).toEqual(["T323", "T376"]);
  expect(links()[0].title).toBe("Open worker thread: CI <b>runner</b> \"cloud\"");
  expect(target.querySelector("a b")).toBeNull();
  links()[0].click();
  expect(app.view).toEqual({ kind: "thread", id: "runner", projectId: "p" });
});

it("leaves code, addresses and other links alone", () => {
  markdown("```\nT323\n```\n\n`git log T323` [T323](https://example.com) https://example.com/T323");
  expect(links()).toEqual([]);
  expect(target.querySelectorAll("a").length).toBe(2);
});

it("links nothing outside a project", () => {
  markdown("T323", null);
  expect(target.querySelector("a")).toBeNull();
  expect(target.textContent!.trim()).toBe("T323");
});

it("keeps a rendered message in place while its workers only change state", () => {
  markdown("T323 and T400");
  const before = links()[0];
  projects.threads = { p: projects.threads.p.map((t) => ({ ...t, status: "working" })) };
  flushSync();
  expect(links()[0]).toBe(before);
  projects.threads = { p: [...projects.threads.p, worker("new", 400, "New")] };
  flushSync();
  expect(names()).toEqual(["T323", "T400"]);
});

it("links Council's notes and question cards", async () => {
  shown = mount(ThreadText, { target, props: { text: "Thread 323 \"CI\" stopped. Thread 5 is gone.", projectId: "p" } });
  flushSync();
  expect(names()).toEqual(["Thread 323"]);
  expect(target.textContent).toBe("Thread 323 \"CI\" stopped. Thread 5 is gone.");
  links()[0].click();
  expect(app.view).toEqual({ kind: "thread", id: "runner", projectId: "p" });
  await unmount(shown);
  const d = { id: "d", project_id: "p", asked_by: "Coordinator", question: "Restart the land fix (T376)?", options: ["Yes"], recommended: 0, answer: null } as unknown as Decision;
  shown = mount(DecisionCard, { target, props: { d } });
  flushSync();
  expect(names()).toEqual(["T376"]);
  links()[0].click();
  expect(app.view).toEqual({ kind: "thread", id: "land", projectId: "p" });
});
