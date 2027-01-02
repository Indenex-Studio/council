// What Council can say about a Claude web session. It sees only check-ins and pushes, never the session itself.
import type { Thread, WebSession } from "./api.svelte";

/** Null when the session is over, or the backend doesn't say. */
export const webSessionOf = (t: Partial<Thread>): WebSession | null =>
  t.cloud && t.backend === "claude" && t.status === "cloud_pending" ? t.web_session ?? null : null;

/** Its turn is over, although its status stays `cloud_pending` until it is marked done. */
export const webOver = (t: Partial<Thread>) => ["finished", "stopped"].includes(webSessionOf(t)?.state ?? "");

/** Why a stopped session stopped. */
export function whyStopped(s: WebSession): string {
  const kind = s.ended?.replace(/^failed /, "");
  switch (kind) {
    case "finished": return "Its turn ended without finishing the work";
    case "rate_limit": return "It reached a usage limit";
    case "model_not_found": return "Its model isn't available";
    case "authentication_failed": case "oauth_org_not_allowed": case "account_on_hold": case "billing_error": case "cloud_credential_error":
      return "There is a problem with its Claude account";
    default: return "Its turn ended with an error" + (kind ? ` (${kind.replaceAll("_", " ")})` : "");
  }
}

/** What it last showed, for "… at 3:04 PM" and "… 4m ago". */
export const lastSign = (s: WebSession) => s.sign_at !== null && s.sign_at === s.check_in_at ? "Checked in" : "Pushed";
