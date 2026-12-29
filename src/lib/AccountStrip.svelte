<script lang="ts">
  import { app } from "./state.svelte";
  import BackendMark from "./BackendMark.svelte";
  import { chat } from "./chat.svelte";

  function resets(sec: number | null | undefined): string {
    if (!sec) return "";
    const ms = sec * 1000 - Date.now();
    if (ms <= 0) return "";
    const h = Math.round(ms / 3_600_000);
    return h >= 48 ? ` · resets in ${Math.round(h / 24)} days` : h >= 1 ? ` · resets in ${h} h` : ` · resets in ${Math.max(1, Math.round(ms / 60_000))} min`;
  }
  function ago(ms: number | null | undefined): string {
    if (!ms) return "";
    const m = Math.round((Date.now() - ms) / 60_000);
    return m < 1 ? " (just now)" : m < 60 ? ` (${m} min ago)` : ` (${Math.round(m / 60)} h ago)`;
  }

  const label = { ok: "Ready", signed_out: "Signed out", limited: "Usage limit", unknown: "Not checked" };
  const dot = { ok: "ok", signed_out: "bad", limited: "warn", unknown: "unknown" };
</script>

<div class="strip" aria-label="Accounts">
  {#each app.accounts as a (a.id)}
    {@const h = app.accountHealth(a.id)}
    {@const l = chat.limits[a.id]}
    {@const pct = l?.used_pct}
    <button class="acct row ghost" title="{a.name}: {label[h]}{pct != null ? ` · ${Math.round(pct)}% of usage used${resets(l?.usage_resets_at)}${ago(l?.checked_at)}` : ' · usage shows after its next reply'}" onclick={() => (app.view = { kind: "settings", section: "accounts" })}>
      <BackendMark kind={a.kind} size={14} />
      <span class="grow name">{a.name}</span>
      {#if pct != null}<span class="pct" class:mid={pct >= 70} class:high={pct >= 90}>{Math.round(pct)}%</span>{/if}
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
  .pct { font-size: 11px; color: var(--muted); font-variant-numeric: tabular-nums; margin-right: 6px; }
  .pct.mid { color: var(--warn, #d9a23a); }
  .pct.high { color: var(--bad); font-weight: 600; }
</style>
