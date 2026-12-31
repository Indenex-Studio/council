// Dictation: record the microphone, transcribe on this computer (Whisper large-v3), hand back text.
// While you talk, a quick pass every second shows the words live (LiveCaption); when you stop, a
// careful pass produces the text that goes into the box. One recording at a time, from a mic button
// or Ctrl+Shift+Space in any text box.
import { api } from "./api.svelte";
import { openLayer } from "./layers";
import { projects } from "./projects.svelte";

type Sink = (text: string) => void;

/** Live passes cover at most this much audio; older audio is settled into `committed`. */
const WINDOW_S = 24;

class Dictation {
  state = $state<"idle" | "recording" | "working">("idle");
  /** Which button owns the current recording. */
  owner = $state<string | null>(null);
  level = $state(0);
  seconds = $state(0);
  error = $state<string | null>(null);
  /** What has been heard so far (settled text + the latest live guess). */
  live = $state("");

  #generation = 0;
  #sink: Sink | null = null;
  #stream: MediaStream | null = null;
  #ctx: AudioContext | null = null;
  #rate = 48000;
  #chunks: Float32Array[] = [];
  #timer: ReturnType<typeof setInterval> | undefined;
  #started = 0;
  /** Settled text and the sample offset (at the input rate) it covers up to. */
  #committed = "";
  #offset = 0;
  #inFlight = false;
  #closeLayer: (() => void) | undefined;

  #hint() {
    return ["Council", ...projects.list.map((p) => p.name)].join(", ") + ".";
  }

  async start(owner: string, sink: Sink, opener?: HTMLElement) {
    if (this.state !== "idle") return;
    const generation = ++this.#generation;
    this.#inFlight = false;
    this.error = null;
    this.#sink = sink;
    this.owner = owner;
    // From the request on, not from when the microphone answers: Escape cancels a slow start too, and
    // whatever opens meanwhile stays on top.
    this.#closeLayer?.();
    this.#closeLayer = openLayer({ close: () => this.cancel(), opener });
    try {
      await api.voiceArm();
      if (generation !== this.#generation) return;
      const stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
      if (generation !== this.#generation) {
        stream.getTracks().forEach(t => t.stop());
        return;
      }
      this.#stream = stream;
      this.#ctx = new AudioContext();
    } catch (e) {
      if (generation !== this.#generation) return;
      this.cancel();
      this.error = /NotAllowed|denied/i.test(String(e)) ? "Microphone access was refused." : `Can't use the microphone: ${e}`;
      return;
    }
    const ctx = this.#ctx;
    this.#rate = ctx.sampleRate;
    const src = ctx.createMediaStreamSource(this.#stream);
    // ScriptProcessor is old but works everywhere Council runs (WebKitGTK, Safari, Chrome).
    const proc = ctx.createScriptProcessor(4096, 1, 1);
    this.#chunks = [];
    this.#committed = "";
    this.#offset = 0;
    this.live = "";
    proc.onaudioprocess = (e) => {
      if (generation !== this.#generation || this.state !== "recording") return;
      const d = e.inputBuffer.getChannelData(0);
      this.#chunks.push(new Float32Array(d));
      let peak = 0;
      for (let i = 0; i < d.length; i += 16) peak = Math.max(peak, Math.abs(d[i]));
      this.level = Math.min(1, peak * 3);
    };
    src.connect(proc);
    proc.connect(ctx.destination);
    this.state = "recording";
    this.#started = Date.now();
    this.seconds = 0;
    let tick = 0;
    this.#timer = setInterval(() => {
      if (generation !== this.#generation) return;
      this.seconds = Math.floor((Date.now() - this.#started) / 1000);
      if (this.seconds >= 600) void this.stop();
      if (++tick % 4 === 0) void this.#livePass();
    }, 250);
  }

  #all(): Float32Array {
    const n = this.#chunks.reduce((a, c) => a + c.length, 0);
    const all = new Float32Array(n);
    let o = 0;
    for (const c of this.#chunks) {
      all.set(c, o);
      o += c.length;
    }
    return all;
  }

  /** A quick pass over the audio not yet settled; settles it once it passes the window. */
  async #livePass() {
    if (this.#inFlight || this.state !== "recording") return;
    const all = this.#all();
    const part = all.subarray(this.#offset);
    if (part.length < this.#rate * 0.8) return;
    const generation = this.#generation;
    this.#inFlight = true;
    const end = all.length;
    try {
      const pcm = await to16k([part], this.#rate);
      if (generation !== this.#generation) return;
      const text = (await api.voiceTranscribe(pcm, this.#hint(), true)).trim();
      if (generation !== this.#generation) return;
      if (part.length >= this.#rate * WINDOW_S) {
        this.#committed = join(this.#committed, text);
        this.#offset = end;
        this.live = this.#committed;
      } else {
        this.live = join(this.#committed, text);
      }
    } catch {
      /* the final pass reports errors */
    } finally {
      if (generation === this.#generation) this.#inFlight = false;
    }
  }

  #release() {
    this.#closeLayer?.();
    clearInterval(this.#timer);
    this.#stream?.getTracks().forEach((t) => t.stop());
    this.#stream = null;
    const ctx = this.#ctx;
    this.#ctx = null;
    this.level = 0;
    return ctx;
  }

  cancel() {
    ++this.#generation;
    this.#sink = null;
    this.#chunks = [];
    this.#committed = "";
    void this.#release()?.close();
    this.state = "idle";
    this.owner = null;
    this.live = "";
  }

  async stop() {
    if (this.state !== "recording") return;
    void this.#release()?.close();
    // Retire any pending live pass before the careful pass takes ownership.
    const generation = ++this.#generation;
    const sink = this.#sink;
    this.#sink = null;
    this.state = "working";
    try {
      // The careful pass over what isn't settled yet; settled text came from earlier windows.
      const rest = this.#all().subarray(this.#offset);
      let tail = "";
      if (rest.length > this.#rate * 0.25) {
        const pcm = await to16k([rest], this.#rate);
        if (generation !== this.#generation) return;
        tail = (await api.voiceTranscribe(pcm, this.#hint())).trim();
        if (generation !== this.#generation) return;
      }
      const text = join(this.#committed, tail).trim();
      this.#chunks = [];
      if (text) sink?.(text);
      else this.error = "Didn't catch anything. Try again a little closer to the mic.";
    } catch (e) {
      if (generation === this.#generation) this.error = String(e);
    } finally {
      if (generation === this.#generation) {
        this.state = "idle";
        this.owner = null;
        this.live = "";
        this.#chunks = [];
        this.#committed = "";
      }
    }
  }

  toggle(owner: string, sink: Sink, opener?: HTMLElement) {
    if (this.state === "recording") return this.owner === owner ? this.stop() : undefined;
    return this.start(owner, sink, opener);
  }
}

function join(a: string, b: string) {
  return !a ? b : !b ? a : `${a} ${b}`;
}

async function to16k(chunks: Float32Array[], rate: number): Promise<Float32Array> {
  const n = chunks.reduce((a, c) => a + c.length, 0);
  const all = new Float32Array(n);
  let o = 0;
  for (const c of chunks) {
    all.set(c, o);
    o += c.length;
  }
  if (rate === 16000 || n === 0) return all;
  const out = Math.ceil((n * 16000) / rate);
  const off = new OfflineAudioContext(1, out, 16000);
  const buf = off.createBuffer(1, n, rate);
  buf.getChannelData(0).set(all);
  const s = off.createBufferSource();
  s.buffer = buf;
  s.connect(off.destination);
  s.start();
  return (await off.startRendering()).getChannelData(0);
}

/** Add dictated text after what's already typed. */
export function joinText(cur: string, add: string): string {
  if (!cur.trim()) return add;
  return cur.replace(/\s*$/, "") + (/[\n]$/.test(cur) ? "" : " ") + add;
}

export const dictation = new Dictation();

// A textarea can stay mounted while its conversation changes. Remember the
// original draft for a shortcut recording, preserving normal cursor insertion
// while the same field still owns it.
const targets = new WeakMap<HTMLElement, Sink>();
export function dictationTarget(field: HTMLTextAreaElement, sink: Sink) {
  targets.set(field, sink);
  return {
    update(next: Sink) { targets.set(field, next); },
    destroy() { targets.delete(field); },
  };
}

/** Ctrl+Shift+Space: dictate into the focused text box (press again to stop, Esc to cancel). */
export function installShortcut() {
  window.addEventListener("keydown", (e) => {
    if (!(e.ctrlKey && e.shiftKey && e.code === "Space")) return;
    e.preventDefault();
    const el = document.activeElement;
    const field = el instanceof HTMLTextAreaElement || (el instanceof HTMLInputElement && ["text", "search", ""].includes(el.type)) ? el : null;
    if (dictation.state === "recording") {
      void dictation.stop();
      return;
    }
    if (!field) return;
    const owner = targets.get(field);
    void dictation.start("shortcut", (text) => {
      if (owner && (!field.isConnected || targets.get(field) !== owner)) {
        owner(text);
        return;
      }
      const start = field.selectionStart ?? field.value.length;
      const before = field.value.slice(0, start);
      const add = (before && !/\s$/.test(before) ? " " : "") + text;
      field.setRangeText(add, start, field.selectionEnd ?? start, "end");
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.focus();
    }, field);
  });
}
