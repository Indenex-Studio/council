// Dictation: record the microphone, transcribe on this computer (Whisper large-v3), hand back text.
// One recording at a time, from a mic button or Ctrl+Shift+Space in any text box.
import { api } from "./api.svelte";
import { projects } from "./projects.svelte";

type Sink = (text: string) => void;

class Dictation {
  state = $state<"idle" | "recording" | "working">("idle");
  /** Which button owns the current recording. */
  owner = $state<string | null>(null);
  level = $state(0);
  seconds = $state(0);
  error = $state<string | null>(null);

  #sink: Sink | null = null;
  #stream: MediaStream | null = null;
  #ctx: AudioContext | null = null;
  #chunks: Float32Array[] = [];
  #timer: ReturnType<typeof setInterval> | undefined;
  #started = 0;

  async start(owner: string, sink: Sink) {
    if (this.state !== "idle") return;
    this.error = null;
    this.#sink = sink;
    this.owner = owner;
    try {
      await api.voiceArm();
      this.#stream = await navigator.mediaDevices.getUserMedia({ audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true } });
    } catch (e) {
      this.owner = null;
      this.error = /NotAllowed|denied/i.test(String(e)) ? "Microphone access was refused." : `Can't use the microphone: ${e}`;
      return;
    }
    const ctx = new AudioContext();
    this.#ctx = ctx;
    const src = ctx.createMediaStreamSource(this.#stream);
    // ScriptProcessor is old but works everywhere Council runs (WebKitGTK, Safari, Chrome).
    const proc = ctx.createScriptProcessor(4096, 1, 1);
    this.#chunks = [];
    proc.onaudioprocess = (e) => {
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
    this.#timer = setInterval(() => {
      this.seconds = Math.floor((Date.now() - this.#started) / 1000);
      if (this.seconds >= 600) void this.stop();
    }, 250);
  }

  #release() {
    clearInterval(this.#timer);
    this.#stream?.getTracks().forEach((t) => t.stop());
    this.#stream = null;
    const ctx = this.#ctx;
    this.#ctx = null;
    this.level = 0;
    return ctx;
  }

  cancel() {
    if (this.state !== "recording") return;
    void this.#release()?.close();
    this.state = "idle";
    this.owner = null;
  }

  async stop() {
    if (this.state !== "recording") return;
    const ctx = this.#release();
    const rate = ctx?.sampleRate ?? 48000;
    void ctx?.close();
    this.state = "working";
    try {
      const pcm = await to16k(this.#chunks, rate);
      this.#chunks = [];
      const hint = ["Council", ...projects.list.map((p) => p.name)].join(", ") + ".";
      const text = (await api.voiceTranscribe(pcm, hint)).trim();
      if (text) this.#sink?.(text);
      else this.error = "Didn't catch anything. Try again a little closer to the mic.";
    } catch (e) {
      this.error = String(e);
    } finally {
      this.state = "idle";
      this.owner = null;
    }
  }

  toggle(owner: string, sink: Sink) {
    if (this.state === "recording") return this.owner === owner ? this.stop() : undefined;
    return this.start(owner, sink);
  }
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

/** Ctrl+Shift+Space: dictate into the focused text box (press again to stop, Esc to cancel). */
export function installShortcut() {
  window.addEventListener("keydown", (e) => {
    if (e.key === "Escape" && dictation.state === "recording" && dictation.owner === "shortcut") {
      dictation.cancel();
      return;
    }
    if (!(e.ctrlKey && e.shiftKey && e.code === "Space")) return;
    e.preventDefault();
    const el = document.activeElement;
    const field = el instanceof HTMLTextAreaElement || (el instanceof HTMLInputElement && ["text", "search", ""].includes(el.type)) ? el : null;
    if (dictation.state === "recording") {
      void dictation.stop();
      return;
    }
    if (!field) return;
    void dictation.start("shortcut", (text) => {
      const start = field.selectionStart ?? field.value.length;
      const before = field.value.slice(0, start);
      const add = (before && !/\s$/.test(before) ? " " : "") + text;
      field.setRangeText(add, start, field.selectionEnd ?? start, "end");
      field.dispatchEvent(new Event("input", { bubbles: true }));
      field.focus();
    });
  });
}
