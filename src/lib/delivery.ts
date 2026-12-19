import type { ThreadView } from "./api.svelte";

/** The total and publication counts can fail independently. */
export function deliveryStatus(delivery: ThreadView["delivery"]) {
  if (!delivery) return null;
  const { uncommitted, unpushed, commits, pushed } = delivery;
  const parts = uncommitted ? ["uncommitted changes"] : [];
  const pending = unpushed !== null && unpushed > 0;
  if (pushed === null) {
    parts.push("remote branch status unknown");
  } else if (pending) {
    parts.push(`${unpushed} commit${unpushed === 1 ? "" : "s"} ${pushed ? "not pushed" : "not on GitHub yet"}`);
  } else if (unpushed === null) {
    parts.push(commits === null ? "commit count and publication status unknown" : "publication status unknown");
  } else if (commits === null) {
    parts.push("commit count unknown");
  } else if (pushed === true && unpushed === 0 && commits > 0 && !uncommitted) {
    parts.push("all on GitHub");
  }
  return parts.length ? { text: parts.join(", "), warning: uncommitted || pending } : null;
}
