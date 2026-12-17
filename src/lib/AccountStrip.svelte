<script lang="ts">
  import { app } from "./state.svelte";
  import BackendMark from "./BackendMark.svelte";

  const label = { ok: "Ready", signed_out: "Signed out", limited: "Usage limit", unknown: "Not checked" };
  const dot = { ok: "ok", signed_out: "bad", limited: "warn", unknown: "unknown" };
</script>

<div class="strip" aria-label="Accounts">
  {#each app.accounts as a (a.id)}
    {@const h = app.accountHealth(a.id)}
    <button class="acct row ghost" title="{a.name}: {label[h]}" onclick={() => (app.view = { kind: "setup" })}>
      <BackendMark kind={a.kind} size={14} />
      <span class="grow name">{a.name}</span>
      <span class="dot {dot[h]}"></span>
    </button>
  {/each}
  {#if app.accounts.length === 0}
    <p class="small muted pad">No accounts. Add one in Settings.</p>
  {/if}
</div>

<style>
  .strip { border-top: 1px solid var(--border); margin-top: 8px; padding-top: 6px; }
  .acct { width: 100%; padding: 3px 10px; font-size: 12.5px; border: none; text-align: left; }
  .name { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .pad { margin: 4px 10px; }
</style>
