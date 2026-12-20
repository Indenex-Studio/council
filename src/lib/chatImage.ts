export type ImageScope =
  | { kind: "chat"; chatId: string; projectId: string | null; generation: number; messageId: string }
  | { kind: "item"; projectId: string; threadId: string; itemId: string }
  | { kind: "decision"; projectId: string; decisionId: string };

export function validImageId(id: string) {
  return typeof id === "string" && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id);
}

// Rust verifies the signature and size before returning bytes. Binary Tauri
// responses carry no MIME type, so label only the four supported raster types.
export function imageBlob(raw: ArrayBuffer | number[]) {
  // The IPC postMessage fallback can return a JSON byte array.
  const bytes = Array.isArray(raw) ? Uint8Array.from(raw).buffer : raw;
  const head = String.fromCharCode(...new Uint8Array(bytes, 0, Math.min(12, bytes.byteLength)));
  const type = head.startsWith("\x89PNG\r\n\x1a\n") ? "image/png" :
    head.startsWith("\xff\xd8\xff") ? "image/jpeg" :
    head.startsWith("GIF87a") || head.startsWith("GIF89a") ? "image/gif" :
    head.startsWith("RIFF") && head.slice(8) === "WEBP" ? "image/webp" : null;
  if (!type) throw Error("Invalid image");
  return new Blob([bytes], { type });
}

type Options = {
  load: (signal: AbortSignal) => Promise<Blob>;
  settled: (url: string | null) => void;
};

// One keyed <img> owns one read and, if successful, one object URL. A Tauri
// invoke can't be cancelled, so discard late replies even after aborting.
export function mountImage(node: HTMLImageElement, { load, settled }: Options) {
  const controller = new AbortController();
  const { signal } = controller;
  let url: string | undefined;
  let observer: IntersectionObserver | undefined;
  async function start() {
    observer?.disconnect();
    if (signal.aborted) return;
    try {
      const blob = await load(signal);
      if (signal.aborted) return;
      const src = URL.createObjectURL(blob);
      url = src;
      node.addEventListener("load", () => settled(src), { signal });
      node.addEventListener("error", () => settled(null), { signal });
      node.src = src;
    } catch {
      if (!signal.aborted) settled(null);
    }
  }
  // Bound reads when loading older history, including "show all".
  if (typeof IntersectionObserver === "undefined") void start();
  else {
    observer = new IntersectionObserver(entries => {
      if (entries.some(e => e.isIntersecting)) void start();
    }, { rootMargin: "400px" });
    observer.observe(node);
  }
  return {
    destroy() {
      controller.abort();
      observer?.disconnect();
      node.removeAttribute("src");
      if (url) URL.revokeObjectURL(url);
    },
  };
}
