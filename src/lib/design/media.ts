// Pictures and videos of the open revision, read when they are first shown and kept for a while.
import { api } from "../api.svelte";

const cache = new Map<string, Promise<string>>();
const KEEP = 24;

/** A URL for an <img> or <video>. `project` and `revision` keep projects and versions apart. */
export function mediaUrl(project: string, revision: string, path: string): Promise<string> {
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
