import { afterEach, expect, test, vi } from "vitest";
import { mockInvoke } from "./devmock";
import type { UnattendedWindow } from "./api.svelte";

afterEach(() => vi.useRealTimers());

test("owner schedule, cancellation and a single stable morning report", async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  const now = Date.now();
  const get = () => mockInvoke<UnattendedWindow>("unattended_get");
  const schedule = () => mockInvoke("unattended_schedule", { starts: null, ends: now + 60000 });
  await schedule();
  const first = await get();
  expect(first.starts).toBe(now);
  await expect(schedule()).rejects.toMatch(/already scheduled/);
  await mockInvoke("unattended_cancel", { id: first.id });
  expect((await get()).cancelled).toBe(now);
  await schedule();
  await expect(mockInvoke("unattended_cancel", { id: first.id })).rejects.toMatch(/ended/);
  vi.setSystemTime(now + 60000);
  const report = await get();
  expect(report.report).toContain("Fix login bug");
  vi.setSystemTime(now + 120000);
  expect(await get()).toEqual(report);
});
