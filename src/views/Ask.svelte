<script lang="ts">
  import { app } from "../lib/state.svelte";
  import BackendMark from "../lib/BackendMark.svelte";

  // Seat selection is real now; sending arrives in milestone 3.
  // Only the user's explicit choices are stored; everything else defaults to "on unless signed out".
  let overrides = $state<Record<string, boolean>>({});
  const isOn = (id: string) => app.accountHealth(id) !== "signed_out" && (overrides[id] ?? true);
  let prompt = $state("");
</script>

<div class="ask">
  <div class="empty">
    <h1>Ask</h1>
    <p class="muted">Send one prompt to Claude and ChatGPT at the same time and read the answers side by side. Then, if you like, let them discuss.</p>
    <p class="small muted">Sending arrives in milestone 3. Pick your seats now: every signed-in account can take part.</p>
  </div>

  <div class="composer card">
    <div class="seats row">
      {#each app.accounts as a (a.id)}
        {@const h = app.accountHealth(a.id)}
        <label class="seat row" class:off={!isOn(a.id)} title={h === "signed_out" ? "Signed out" : a.name}>
          <input type="checkbox" checked={isOn(a.id)} disabled={h === "signed_out"} onchange={(e) => (overrides[a.id] = e.currentTarget.checked)} />
          <BackendMark kind={a.kind} size={14} />
          {a.name}
        </label>
      {/each}
    </div>
    <textarea rows="3" placeholder="Ask anything…" bind:value={prompt} aria-label="Prompt"></textarea>
    <div class="row">
      <span class="grow small muted">Ctrl+Enter to send</span>
      <button class="primary" disabled title="Arrives in milestone 3">Send</button>
    </div>
  </div>
</div>

<style>
  .ask { height: 100%; display: flex; flex-direction: column; padding: 28px 36px 24px; gap: 16px; }
  .empty { flex: 1; max-width: 640px; }
  .composer { display: flex; flex-direction: column; gap: 10px; }
  .seats { flex-wrap: wrap; gap: 6px; }
  .seat { border: 1px solid var(--border); border-radius: 999px; padding: 3px 10px 3px 6px; font-size: 13px; cursor: pointer; gap: 6px; }
  .seat.off { opacity: 0.6; }
  textarea { resize: vertical; min-height: 70px; }
</style>
