// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { dictation } from "./voice.svelte";
import { api } from "./api.svelte";

it.each(["live", "final"])("discards a cancelled 24-second %s pass across restart", async mode => {
  vi.useFakeTimers();
  const feed: ((seconds: number) => void)[] = [];
  vi.stubGlobal("navigator", { mediaDevices: { getUserMedia: async () => ({ getTracks: () => [] }) } });
  vi.stubGlobal("AudioContext", class {
    sampleRate = 16000;
    createMediaStreamSource() { return { connect() {} }; }
    createScriptProcessor() {
      const processor = { connect() {}, onaudioprocess: (_event: unknown) => {} };
      feed.push(seconds => processor.onaudioprocess({
        inputBuffer: { getChannelData: () => new Float32Array(seconds * 16000) },
      }));
      return processor;
    }
    close() {}
  });
  vi.spyOn(api, "voiceArm").mockResolvedValue(undefined);
  let resolveOld!: (s: string) => void;
  const old = new Promise<string>(resolve => { resolveOld = resolve; });
  let resolveNew!: (s: string) => void;
  const current = new Promise<string>(resolve => { resolveNew = resolve; });
  const calls = vi.spyOn(api, "voiceTranscribe").mockReturnValueOnce(old)
    .mockReturnValueOnce(current).mockResolvedValue("B final");
  const a = vi.fn(), b = vi.fn();
  try {
    await dictation.start("A", a);
    await vi.advanceTimersByTimeAsync(23000);
    feed[0](24);
    const stopping = mode === "final" ? dictation.stop() : undefined;
    await vi.advanceTimersByTimeAsync(1000);
    expect(calls).toHaveBeenCalledTimes(1);
    expect(calls.mock.calls[0][0].length).toBe(24 * 16000);
    dictation.cancel();
    await dictation.start("B", b);
    feed[0](24);
    feed[1](1);
    await vi.advanceTimersByTimeAsync(1000);
    expect(calls).toHaveBeenCalledTimes(2);
    resolveOld("A synthetic");
    await stopping;
    await vi.advanceTimersByTimeAsync(1000);
    expect(dictation.live).toBe("");
    expect(dictation.owner).toBe("B");
    expect(calls).toHaveBeenCalledTimes(2);
    expect(calls.mock.calls[1][0].length).toBe(16000);
    resolveNew("B preview");
    await vi.advanceTimersByTimeAsync(0);
    expect(dictation.live).toBe("B preview");
    await dictation.stop();
    expect(a).not.toHaveBeenCalled();
    expect(b.mock.calls).toEqual([["B final"]]);
  } finally {
    dictation.cancel();
    vi.unstubAllGlobals();
    vi.restoreAllMocks();
    vi.useRealTimers();
  }
});
