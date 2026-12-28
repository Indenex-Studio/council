// Which links in a message may leave Council. The same rules as src-tauri/src/weblink.rs, which
// checks again before it opens the desktop's browser. On Council Remote this is the only check.
export const NOT_A_WEB_LINK = "Council only opens normal http and https links";

/** The address as the URL parser reads it, or null when it isn't a plain web address. */
export function webAddress(raw: string): string | null {
  // The parser forgives control characters, missing slashes and an empty user name.
  if (/[\s\p{Cc}]/u.test(raw)) return null;
  const authority = /^https?:\/\/([^/\\?#]+)/i.exec(raw)?.[1];
  if (!authority || authority.includes("@")) return null;
  try {
    const url = new URL(raw);
    const plain = /^https?:$/.test(url.protocol) && url.hostname && !url.username && !url.password;
    return plain ? url.href : null;
  } catch {
    return null;
  }
}
