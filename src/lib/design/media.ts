// Pictures and videos of the open revision, read when they are first shown. Pictures are kept for a while.
import { api, inTauri, playerUrl } from "../api.svelte";

const cache = new Map<string, Promise<string>>();
const KEEP = 24;
const address = (...parts: string[]) => "/design/" + parts.map(encodeURIComponent).join("/");

/** A URL for an <img>. `project` and `revision` keep projects and versions apart. */
export function mediaUrl(project: string, revision: string, path: string): Promise<string> {
  // The app loads a picture beside the page. As a text of several megabytes, each one would hold the page up.
  if (inTauri) return Promise.resolve("council-visual://localhost" + address(project, revision, path));
  const key = JSON.stringify([project, revision, path]);
  const known = cache.get(key);
  if (known) {
    cache.delete(key);
    cache.set(key, known);
    return known;
  }
  const load = api.designMedia(project, revision, path);
  cache.set(key, load);
  load.catch(() => cache.delete(key));
  if (cache.size > KEEP) cache.delete(cache.keys().next().value!);
  return load;
}

/** A URL for a <video>. The window's security policy plays no data: URL, so playerUrl gives the address. It
 *  isn't kept, as videos are large: whoever asked for it calls URL.revokeObjectURL when done. */
export async function videoUrl(project: string, revision: string, path: string): Promise<string> {
  const url = await api.designMedia(project, revision, path), at = url.indexOf(",");
  const bytes = atob(url.slice(at + 1)), out = new Uint8Array(bytes.length);
  for (let i = 0; i < bytes.length; i++) out[i] = bytes.charCodeAt(i);
  return playerUrl(new Blob([out], { type: url.slice("data:".length, url.indexOf(";")) }), address(project, revision, path));
}
