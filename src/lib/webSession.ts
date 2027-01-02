// What Council can say about a Claude web session. It sees only check-ins and pushes, never the session itself.
import type { Thread, WebSession } from "./api.svelte";

/** Null when the session is over, or the backend doesn't say. */
export const webSessionOf = (t: Partial<Thread>): WebSession | null =>
  t.cloud && t.backend === "claude" && t.status === "cloud_pending" ? t.web_session ?? null : null;

/** Its turn is over, although its status stays `cloud_pending` until it is marked done. */
export const webFinished = (t: Partial<Thread>) => webSessionOf(t)?.state === "finished";

/** What it last showed, for "… at 3:04 PM" and "… 4m ago". */
export const lastSign = (s: WebSession) => s.sign_at !== null && s.sign_at === s.check_in_at ? "Checked in" : "Pushed";
