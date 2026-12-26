// Sample data for the browser dev preview (`npm run dev`) and the page's tests.
import type { Overview } from "../api.svelte";

export function mockOverview(now: number): Overview {
  const m = 60_000, h = 60 * m;
  return {
    generated_at: now, measured_from: now - 24 * h,
    projects: [
      { id: "p2", name: "Council", local: 0, cloud: 0, needs_you: 0, quiet: 0, queued: 0, waiting: [], unchecked: 0, finished: 0, median_wait_ms: null },
      {
        id: "p1", name: "Hearthwood", local: 1, cloud: 5, needs_you: 1, quiet: 2, queued: 4, unchecked: 0, finished: 11, median_wait_ms: 7 * m,
        waiting: [
          { reason: "The project is at its limit of 6 parallel workers", workers: [{ id: "t448", number: 448 }, { id: "t449", number: 449 }] },
          { reason: "Waiting for T441 to finish", workers: [{ id: "t450", number: 450 }] },
          { reason: "T438 is working on the same files (src/Combat)", workers: [{ id: "t451", number: 451 }] },
        ],
      },
    ],
    computer: { supported: true, cpu_used_pct: 23.4, memory_used_pct: 59.55, memory_total_bytes: 64 * 2 ** 30, slots_used: 2, slots: 3, slot_use: 0.31, idle_while_ready_ms: 0, builds: 0, builds_waiting: 0 },
    devices: [{ name: "laptop", running: 0 }],
    accounts: [
      { id: "a3", name: "ChatGPT", kind: "codex", running: 1, models: [{ name: "gpt-5.5-codex", workers: 1, confirmed: true }], limited: false, limited_until: null, short_used_pct: 37.5, short_resets_at: now + 2 * h, weekly_used_pct: 92, weekly_resets_at: now + 70 * h, usage_read_at: now - 4 * m },
      { id: "a1", name: "Claude", kind: "claude", running: 2, models: [{ name: "claude-opus-5-6", workers: 2, confirmed: true }], limited: false, limited_until: null, short_used_pct: 18, short_resets_at: now + 3 * h, weekly_used_pct: 41, weekly_resets_at: now + 90 * h, usage_read_at: now - m },
      { id: "a2", name: "Claude 2", kind: "claude", running: 3, models: [{ name: "claude-opus-5-6", workers: 3, confirmed: false }], limited: false, limited_until: null, short_used_pct: null, short_resets_at: null, weekly_used_pct: null, weekly_resets_at: null, usage_read_at: null },
    ],
  };
}
