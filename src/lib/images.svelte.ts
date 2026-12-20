import { api } from "./api.svelte";

type Preview = { id: string; url: string; failed?: boolean };

// FileList and DataTransferItemList often expose the same files through
// different wrappers. Match one-for-one, preserving distinct equal-size files.
export function imageFiles(data: DataTransfer | null) {
  const files = Array.from(data?.files ?? []).filter(f => f.type.startsWith("image/"));
  const unmatched = files.slice();
  for (const item of Array.from(data?.items ?? [])) {
    if (item.kind !== "file") continue;
    const f = item.getAsFile();
    if (!f || !(f.type || item.type).startsWith("image/")) continue;
    const i = unmatched.findIndex(x => x === f || (x.name === f.name && x.size === f.size && x.type === f.type));
    if (i < 0) files.push(f);
    else unmatched.splice(i, 1);
  }
  return files;
}

function read(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = reader.onabort = () => reject(reader.error ?? Error("Cannot read this image"));
    reader.readAsDataURL(file);
  });
}

export class ImageDraft {
  pending = $state<Preview[]>([]);
  adding = $state(0);
  imageError = $state("");
  private scope?: string;
  private epoch = 0;

  // A seat switch can reuse a mounted component and its text draft.
  bindImages(scope: string) {
    if (this.scope !== undefined && this.scope !== scope) {
      const hadImages = this.adding || this.pending.length;
      this.forgetImages();
      if (hadImages) this.imageError = "Recipients changed. Attach your images again.";
    }
    this.scope = scope;
  }

  forgetImages() {
    this.attempt = undefined;
    this.cancelImages();
    this.pending = [];
  }

  cancelImages() {
    this.epoch++;
    this.adding = 0;
    this.imageError = "";
  }

  get blocked() { return !!this.adding || !!this.imageError; }

  // Keep the same token through transport errors and keyed remounts.
  // Only an acknowledgement or a different payload starts a new send.
  private attempt?: { key: string; id: string };
  snapshot(text: string, recipients?: unknown) {
    const sent = new Set(this.pending);
    const ids = [...sent].map(p => p.id);
    Object.freeze(ids);
    const key = JSON.stringify([this.scope, recipients, text, ids]);
    if (this.attempt?.key !== key) {
      // getRandomValues works on non-HTTPS Remote too.
      const id = Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join("");
      this.attempt = { key, id };
    }
    const attempt = this.attempt;
    return {
      ids,
      sendId: attempt.id,
      accept: () => {
        if (this.attempt === attempt) this.attempt = undefined;
        this.pending = this.pending.filter(p => !sent.has(p));
      },
    };
  }

  async attach(files: File[] | "clipboard") {
    const epoch = this.epoch;
    const count = files === "clipboard" ? 1 : files.length;
    if (this.pending.length + this.adding + count > 10) {
      this.imageError = "At most 10 images per message.";
      return;
    }
    this.adding += count;
    this.imageError = "";
    try {
      if (files === "clipboard") {
        const image = await api.clipboardImage!();
        if (epoch !== this.epoch) return;
        if (image) this.pending.push({ id: image[0], url: image[1] });
        else this.imageError = "No image found. Copy a screenshot or attach an image file.";
      } else {
        for (const file of files) {
          if (file.size > 20 * 1024 * 1024) throw Error("That image is over 20 MB");
          const url = await read(file);
          if (epoch !== this.epoch) return;
          const id = await api.chatImageAdd(url);
          if (epoch !== this.epoch) return;
          this.pending.push({ id, url });
        }
      }
    } catch (e) {
      if (epoch === this.epoch) this.imageError = String(e);
    } finally {
      if (epoch === this.epoch) this.adding -= count;
    }
  }
}

type Options = { draft: ImageDraft; scope: string; enabled: boolean };

// Bound to the composer, not the window. Let WebKit handle text and selection
// normally unless an actual image File needs to be consumed.
export function imageInput(node: HTMLElement, options: Options) {
  function update(next: Options) {
    options = next;
    if (next.enabled) next.draft.bindImages(next.scope);
  }
  update(options);
  function paste(e: ClipboardEvent) {
    if (!(e.target instanceof HTMLTextAreaElement) || e.defaultPrevented) return;
    const data = e.clipboardData;
    const files = imageFiles(data);
    const text = data?.getData?.("text/plain") ?? "";
    const advertised = Array.from(data?.items ?? []).some(i => i.type.startsWith("image/")) ||
      Array.from(data?.types ?? []).some(t => t.startsWith("image/"));
    if (!options.enabled) {
      if (files.length || advertised) options.draft.imageError = "Wait for chat verification, then paste the image again.";
      return;
    }
    if (files.length) {
      e.preventDefault();
      if (text) {
        e.target.setRangeText(text, e.target.selectionStart, e.target.selectionEnd, "end");
        e.target.dispatchEvent(new Event("input", { bubbles: true }));
      }
      void options.draft.attach(files);
    } else if ((advertised || !text) && e.isTrusted && api.clipboardImage && document.activeElement === e.target) {
      // WebKitGTK 2.52 fires a trusted paste with empty lists for GTK screenshots.
      void options.draft.attach("clipboard");
    } else if (advertised) {
      options.draft.imageError = "This browser couldn't read the image. Attach the file instead.";
    }
  }
  function drag(e: DragEvent) {
    if (options.enabled && Array.from(e.dataTransfer?.types ?? []).includes("Files")) {
      e.preventDefault();
      node.classList.add("dragging");
    }
  }
  function leave() { node.classList.remove("dragging"); }
  function drop(e: DragEvent) {
    leave();
    if (!options.enabled) return;
    const files = imageFiles(e.dataTransfer);
    if (files.length) {
      e.preventDefault();
      void options.draft.attach(files);
    }
  }
  const controller = new AbortController();
  const signal = controller.signal;
  node.addEventListener("paste", paste, { signal });
  node.addEventListener("dragover", drag, { signal });
  node.addEventListener("dragleave", leave, { signal });
  node.addEventListener("drop", drop, { signal });
  return { update, destroy() { controller.abort(); } };
}
