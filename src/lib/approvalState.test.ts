import { expect, test } from "vitest";
import type { Item, ThreadEvent, ThreadView } from "./api.svelte";
import { ApprovalState } from "./approvalState";
import { mockInvoke, mockListen } from "./devmock";

test("expiry invalidates open approval controls even after a stale refresh", async () => {
  const args = { id: "t1" };
  const before = await mockInvoke<ThreadView>("thread_get", args);
  const stale = { ...before.items.find(i => i.kind === "approval")! };
  const state = new ApprovalState();
  const updates: Item[] = [];
  const off = mockListen("thread-event", payload => {
    const e = payload as ThreadEvent;
    if (e.kind === "item_updated") {
      updates.push(e.item);
      state.update(e.item);
    }
  });
  try {
    expect(state.open(stale)).toBe(true);
    await mockInvoke("thread_stop", args);
    await mockInvoke("thread_stop", args);
    expect(updates.map(i => i.status)).toEqual(["expired"]);
    expect(state.open(stale)).toBe(false);
    expect(state.status(stale)).toBe("expired");
    expect(state.open({ ...stale, id: "different" })).toBe(true);
    await expect(mockInvoke("thread_answer", { ...args, itemId: stale.id, allow: true })).rejects.toThrow(/expired/);
  } finally {
    off();
  }
});

test("interruption remains paused until Resume", async () => {
  const args = { id: "t2" };
  await mockInvoke("thread_interrupt", args);
  expect((await mockInvoke<ThreadView>("thread_get", args)).delivery_paused).toBe(true);
  await mockInvoke("thread_resume", args);
  expect((await mockInvoke<ThreadView>("thread_get", args)).delivery_paused).toBe(false);
});
