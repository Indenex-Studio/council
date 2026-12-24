// When a reply was saved, in the viewer's own locale and time zone.

export type ReplyTime = { short: string; full: string; iso: string };

/** `ms` is the stored time of the reply. `today` is `Date.toDateString()` of the current day.
 *  Null when the stored time is missing or unusable: a time is never made up. */
export function replyTime(ms: number | null | undefined, today: string): ReplyTime | null {
  if (typeof ms !== "number" || !(ms > 0)) return null;
  const d = new Date(ms);
  if (Number.isNaN(d.getTime())) return null;
  const time = d.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
  let short = time;
  if (d.toDateString() !== today) {
    const sameYear = d.getFullYear() === new Date(today).getFullYear();
    short = `${d.toLocaleDateString([], { month: "short", day: "numeric", ...(sameYear ? {} : { year: "numeric" }) })}, ${time}`;
  }
  return { short, full: d.toLocaleString([], { dateStyle: "full", timeStyle: "long" }), iso: d.toISOString() };
}
