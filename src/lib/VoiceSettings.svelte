<script lang="ts">
  import { autoClear } from "./flash.svelte";
  import { onMount } from "svelte";
  import { api, isRemote, onEvent, type VoiceStatus } from "./api.svelte";

  let st = $state<VoiceStatus | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  async function load() {
    try {
      st = await api.voiceStatus();
    } catch (e) {
      err = String(e);
    }
  }
  onMount(() => {
    void load();
    const t = setInterval(() => st?.downloading && void load(), 1000);
    let off: (() => void) | undefined;
    void onEvent("voice-changed", () => void load()).then((f) => (off = f));
    return () => {
      clearInterval(t);
      off?.();
    };
  });
  async function download() {
    err = null;
    try {
      await api.voiceDownload();
      await load();
    } catch (e) {
      err = String(e);
    }
  }
</script>

<p class="small muted">Click the mic next to any message box, or press <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Space</kbd> in any text box, talk, and click again (or press the shortcut again) to stop. Esc cancels. The text lands in the box for you to check before sending. Transcribed on this computer by Whisper large-v3, on the graphics card when there is one; on Council Remote, your phone records and this computer transcribes.</p>
{#if err}<div class="error-box small">{err}</div>{/if}
{#if st}
  {#if st.ready}
    <p class="small ok-text">Ready{st.loaded ? " (loaded)" : ""}.</p>
  {:else if st.downloading}
    <div class="small row"><progress max="1" value={st.progress}></progress> Downloading the model… {Math.round(st.progress * 100)}% of {(st.model_bytes / 1e9).toFixed(1)} GB</div>
  {:else}
    {#if st.error}<div class="error-box small">{st.error}</div>{/if}
    {#if isRemote}<p class="small muted">Download the voice model in Council on your computer.</p>
    {:else}<div class="small row"><button onclick={download}>Download the voice model</button><span class="muted">{(st.model_bytes / 1e9).toFixed(1)} GB, once, from the official whisper.cpp model repository; checked against its published checksum.</span></div>{/if}
  {/if}
{/if}

<style>
  .ok-text { color: var(--ok); }
  progress { width: 12rem; }
</style>
