<script lang="ts">
  // Sync between computers: newer data came in, or both computers changed and the user picks one.
  // Also says when Council's data isn't being backed up as asked.
  import { onMount } from "svelte";
  import { ask } from "./ask";
  import { api, isRemote, onEvent, type BackupContents, type BackupStatus } from "./api.svelte";

  let st = $state<BackupStatus | null>(null);
  let busy = $state(false);
  let err = $state<string | null>(null);
  let hidePulled = $state(false);
  let hideProblem = $state(false);
  async function load() {
    try {
      st = await api.backupStatus();
    } catch {
      /* not critical */
    }
  }
  onMount(() => {
    void load();
    let off: (() => void) | undefined;
    void onEvent("backup-changed", () => void load()).then((f) => (off = f));
    return () => off?.();
  });
  async function choose(mine: boolean) {
    const now = c;
    // How much is there isn't always known: then it isn't recommended either.
    if (!mine && now && !fine(now) && !await ask(now.much_less ? "Replace this computer's data with much less?" : "Replace this computer's data?", {
      ok: "Replace it", danger: true,
      detail: `The backup holds ${amount(now.there)}. This computer holds ${amount(now.here)}. Council restarts, and this computer's data is kept in a folder next to Council's data.`,
    })) return;
    busy = true;
    err = null;
    try {
      await api.syncResolve(mine);
      await load();
    } catch (e) {
      err = String(e);
    } finally {
      busy = false;
    }
  }
  const c = $derived(st?.state.conflict ?? null);
  const fine = (c: NonNullable<BackupStatus["state"]["conflict"]>) => !!c.there && !!c.here && !c.much_less;
  const some = (n: number, one: string) => `${n.toLocaleString()} ${one}${n === 1 ? "" : "s"}`;
  const amount = (h?: BackupContents | null) => (h ? `${some(h.projects, "project")}, ${some(h.threads, "worker")} and ${some(h.entries, "message")}` : "an unknown amount");
</script>

{#if c && !isRemote}
  <div class="sync card" role="alert">
    <div class="grow">
      {#if c.first}
        <b>Your backup repository already has data</b> ({c.message}). Use it on this computer, or replace it with what's here?
      {:else}
        <b>Your other computer saved newer data</b> ({c.message}) while this one also has changes. Which do you want to keep?
      {/if}
      {#if c.there && c.here}<div class="small">The backup holds {amount(c.there)}. This computer holds {amount(c.here)}.</div>{/if}
      <div class="small muted">Nothing is lost either way: the other version stays in the backup history{c.first ? "" : " and this computer's data is kept in a folder next to Council's data"}.</div>
      {#if err}<div class="small bad">{err}</div>{/if}
    </div>
    <button class:primary={fine(c)} onclick={() => choose(false)} disabled={busy}>{c.first ? "Use the backup" : "Use the other computer's"}</button>
    <button class:primary={c.much_less} onclick={() => choose(true)} disabled={busy}>{c.first ? "Replace it with this computer's" : "Keep this computer's"}</button>
  </div>
{:else if st?.problem && !hideProblem}
  <div class="sync card small" role="alert">
    <span class="grow">{st.problem} <span class="muted">See Settings → GitHub and backup.</span></span>
    <button class="ghost" onclick={() => (hideProblem = true)} aria-label="Dismiss">×</button>
  </div>
{:else if st?.state.pulled && !hidePulled}
  <div class="sync card small">
    <span class="grow">Brought in newer data from your other computer ({st.state.pulled}).</span>
    <button class="ghost" onclick={() => (hidePulled = true)} aria-label="Dismiss">×</button>
  </div>
{/if}

<style>
  .sync { display: flex; gap: 10px; align-items: center; margin: 8px 12px 0; border-color: var(--accent); flex-wrap: wrap; }
  .grow { flex: 1; min-width: 240px; }
  .bad { color: var(--bad); }
</style>
