// @vitest-environment jsdom
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { Decision } from "../api.svelte";

// Workers and decisions recover from the same reconnect, each on its own answer.
// Council Remote as served: the browser's fetch and one event stream, no Tauri.
const net = vi.hoisted(() => {
  vi.stubEnv("DEV", false);
  const net = { source: undefined as unknown as EventSource, asked: 0, workers: [] as unknown[], rows: (): unknown => ({ ok: [] }), decisions: (): unknown => ({ ok: [] }) };
  vi.stubGlobal("EventSource", class extends EventTarget {
    static CLOSED = 2;
    readyState = 1;
    constructor() {
      super();
      net.source = this as unknown as EventSource;
    }
  });
  vi.stubGlobal("fetch", async (url: string) => {
    const cmd = url.split("/").pop()!;
    if (cmd === "decisions_open") net.asked++;
    if (cmd === "workers_list") net.workers.push(cmd);
    if (cmd === "visuals_list") throw new TypeError("Failed to fetch");
    const answer = cmd === "workers_list" ? await net.rows() : cmd === "decisions_open" ? await net.decisions() : { ok: ["projects_list", "chats_list"].includes(cmd) ? [] : null };
    return { status: 200, json: async () => answer };
  });
  return net;
});

import { api } from "../api.svelte";
import { projects } from "../projects.svelte";

const signoff = { id: "d1", project_id: "p1", answer: null, signoff_for: "w1", signoff_sha: "a".repeat(40), images: ["v1"] } as unknown as Decision;
const open = () => projects.openDecisions.map(d => d.id);
const wait = (ms = 0) => vi.advanceTimersByTimeAsync(ms);
async function outage() {
  net.source.onerror!(new Event("error"));
  await wait(2000);
  net.source.onopen!(new Event("open"));
}

beforeAll(async () => {
  vi.useFakeTimers();
  await projects.init();
  net.source.onopen!(new Event("open"));
});
beforeEach(async () => {
  net.decisions = () => ({ ok: [signoff] });
  net.rows = () => ({ ok: [] });
  // Settle whatever a test left lost.
  await outage();
  await wait(60_000);
  expect([open(), projects.decisionsStale]).toEqual([["d1"], false]);
  net.asked = net.workers.length = 0;
});

it("drops a sign-off that was closed while the connection was lost", async () => {
  net.decisions = () => ({ ok: [] });
  await outage();
  expect(projects.decisionsStale).toBe(true);
  await wait();
  expect([open(), projects.decisionsStale, net.asked]).toEqual([[], false, 1]);
  // Open chats still list it, so they are told.
  expect([...projects.decisionsClosed]).toEqual(["d1"]);
});

it("is unconfirmed from the moment the connection drops, even if a request gets through", async () => {
  net.source.onerror!(new Event("error"));
  expect(projects.decisionsStale).toBe(true);
  net.decisions = () => ({ ok: [] });
  await projects.loadDecisions();
  expect([open(), projects.decisionsStale]).toEqual([[], true]);
  expect([...projects.decisionsClosed]).toEqual(["d1"]);
  net.source.onopen!(new Event("open"));
  await wait();
  expect(projects.decisionsStale).toBe(false);
  expect([...projects.decisionsClosed]).toEqual(["d1"]);
});

it("stays unconfirmed while the request fails, asks again, and then stops", async () => {
  net.decisions = () => { throw new Error("gone"); };
  await outage();
  await wait();
  expect([open(), projects.decisionsStale, net.asked]).toEqual([["d1"], true, 1]);
  net.decisions = () => ({ ok: [] });
  await wait(1000);
  expect([open(), projects.decisionsStale, net.asked]).toEqual([[], false, 2]);
  net.decisions = () => { throw new Error("gone"); };
  await outage();
  await wait(600_000);
  expect([projects.decisionsStale, net.asked]).toEqual([true, 7]);
});

it("never lets an answer from before the gap confirm or replace a newer one", async () => {
  let old!: (answer: unknown) => void;
  net.decisions = () => new Promise(resolve => (old = resolve));
  void projects.loadDecisions();
  await wait();
  let fresh!: (answer: unknown) => void;
  net.decisions = () => new Promise(resolve => (fresh = resolve));
  await outage();
  await wait();
  old({ ok: [signoff] });
  await wait();
  expect(projects.decisionsStale).toBe(true);
  fresh({ ok: [] });
  await wait();
  expect([open(), projects.decisionsStale]).toEqual([[], false]);

  net.decisions = () => new Promise(resolve => (old = resolve));
  void projects.loadDecisions();
  await wait();
  net.decisions = () => ({ ok: [] });
  await projects.loadDecisions();
  old({ ok: [signoff] });
  await wait();
  expect(open()).toEqual([]);
});

const held = () => ({ workers: projects.workersStale, decisions: projects.decisionsStale });
const requests = () => [net.workers.length, net.asked];
function pending() {
  let resolve!: (answer: unknown) => void;
  const answer = new Promise(done => (resolve = done));
  return { resolve, answer: () => answer };
}

it("asks once for the workers and once for the decisions after a reconnect, and holds each until its own answer", async () => {
  const rows = pending(), decisions = pending();
  net.rows = rows.answer;
  net.decisions = decisions.answer;
  net.source.onerror!(new Event("error"));
  expect(held()).toEqual({ workers: true, decisions: true });
  await wait(2000);
  expect(requests()).toEqual([0, 0]);
  net.source.onopen!(new Event("open"));
  await wait();
  expect(requests()).toEqual([1, 0]);
  expect(held()).toEqual({ workers: true, decisions: true });
  rows.resolve({ ok: [] });
  await wait();
  expect(requests()).toEqual([1, 1]);
  expect(held()).toEqual({ workers: false, decisions: true });
  decisions.resolve({ ok: [] });
  await wait();
  expect(held()).toEqual({ workers: false, decisions: false });
  expect(open()).toEqual([]);
  await wait(600_000);
  expect(requests()).toEqual([1, 1]);
});

it("keeps a failure of one from repeating or releasing the other", async () => {
  net.rows = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  expect(held()).toEqual({ workers: true, decisions: false });
  await wait(600_000);
  expect(requests()).toEqual([5, 1]);
  net.rows = () => ({ ok: [] });
  net.decisions = () => ({ error: "Council is busy" });
  net.asked = net.workers.length = 0;
  await outage();
  await wait();
  expect(held()).toEqual({ workers: false, decisions: true });
  await wait(600_000);
  expect(requests()).toEqual([1, 5]);
});

it("asks for nothing while the stream is down, even with a retry due", async () => {
  net.decisions = () => ({ error: "Council is busy" });
  await outage();
  await wait();
  expect(requests()).toEqual([1, 1]);
  net.source.onerror!(new Event("error"));
  await wait(15_000);
  expect(requests()).toEqual([1, 1]);
  net.decisions = () => ({ ok: [] });
  net.source.onopen!(new Event("open"));
  await wait(600_000);
  expect(requests()).toEqual([2, 2]);
  expect(held()).toEqual({ workers: false, decisions: false });
});

it("doesn't hold decisions for one failed request while the stream stays open", async () => {
  await expect(api.visualsList("p1")).rejects.toBeTruthy();
  expect(held()).toEqual({ workers: true, decisions: false });
  await api.projectsList();
  await wait(600_000);
  expect(held()).toEqual({ workers: false, decisions: false });
  expect(requests()).toEqual([1, 0]);
  expect(open()).toEqual(["d1"]);
});

it("waits with the decisions while the network fails the worker list, then asks once for each", async () => {
  net.rows = () => { throw new TypeError("Failed to fetch"); };
  await outage();
  await wait(1000);
  expect(requests()).toEqual([2, 0]);
  expect(held()).toEqual({ workers: true, decisions: true });
  net.rows = () => ({ ok: [] });
  net.decisions = () => ({ ok: [] });
  await api.projectsList();
  await wait(600_000);
  expect(requests()).toEqual([3, 1]);
  expect(held()).toEqual({ workers: false, decisions: false });
  expect(open()).toEqual([]);
});

it("retries decisions the network fails, and asks for the workers once more when they get through", async () => {
  net.decisions = () => { throw new TypeError("Failed to fetch"); };
  await outage();
  await wait();
  expect(requests()).toEqual([1, 1]);
  expect(held()).toEqual({ workers: true, decisions: true });
  net.decisions = () => ({ ok: [] });
  await wait(600_000);
  expect(requests()).toEqual([2, 2]);
  expect(held()).toEqual({ workers: false, decisions: false });
});
