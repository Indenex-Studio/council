import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { replyTime } from "./replyTime";

// Compare without the narrow no-break space some ICU versions put before AM/PM.
const plain = (s?: string) => s?.replace(/\s/g, " ");
const at = (...parts: [number, number, number, number, number]) => new Date(...parts).getTime();
const day = (y: number, m: number, d: number) => new Date(y, m, d).toDateString();
const env = (globalThis as unknown as { process: { env: Record<string, string | undefined> } }).process.env;
const zone = env.TZ;

beforeEach(() => {
  const time = Date.prototype.toLocaleTimeString;
  const date = Date.prototype.toLocaleDateString;
  // An empty locale list means the viewer's own; pin it so the test doesn't depend on the machine.
  vi.spyOn(Date.prototype, "toLocaleTimeString").mockImplementation(function (this: Date, _l, o) { return time.call(this, "en-US", o); });
  vi.spyOn(Date.prototype, "toLocaleDateString").mockImplementation(function (this: Date, _l, o) { return date.call(this, "en-US", o); });
});
afterEach(() => {
  vi.restoreAllMocks();
  if (zone === undefined) delete env.TZ;
  else env.TZ = zone;
});

it("shows only the time today, and adds the date and year when needed", () => {
  const ms = at(2026, 11, 24, 15, 4);
  expect(plain(replyTime(ms, day(2026, 11, 24))?.short)).toBe("3:04 PM");
  expect(plain(replyTime(ms, day(2026, 11, 25))?.short)).toBe("Dec 24, 3:04 PM");
  expect(plain(replyTime(ms, day(2027, 0, 1))?.short)).toBe("Dec 24, 2026, 3:04 PM");
  expect(replyTime(ms, day(2026, 11, 24))?.iso).toBe(new Date(ms).toISOString());
});

it("puts replies on either side of midnight on their own day", () => {
  const today = day(2026, 11, 25);
  expect(plain(replyTime(at(2026, 11, 24, 23, 59), today)?.short)).toBe("Dec 24, 11:59 PM");
  expect(plain(replyTime(at(2026, 11, 25, 0, 0), today)?.short)).toBe("12:00 AM");
});

it("follows the local clock across a daylight saving change", () => {
  env.TZ = "America/New_York";
  const today = day(2026, 10, 1);
  const first = replyTime(Date.UTC(2026, 10, 1, 5, 30), today);
  const second = replyTime(Date.UTC(2026, 10, 1, 6, 30), today);
  expect(plain(first?.short)).toBe("1:30 AM");
  expect(plain(second?.short)).toBe("1:30 AM");
  // The repeated hour is told apart by the full time on hover.
  expect(first?.full).not.toBe(second?.full);
  expect(plain(replyTime(Date.UTC(2026, 10, 1, 7, 30), today)?.short)).toBe("2:30 AM");
});

it("never makes up a time", () => {
  for (const ms of [undefined, null, 0, -1, NaN, Infinity, 9e15]) expect(replyTime(ms, day(2026, 11, 24))).toBeNull();
});
