<script module lang="ts">
  export const HEALTH = { ok: "Ready", signed_out: "Signed out", limited: "Usage limit", unknown: "Not checked" };
  export const DOT = { ok: "ok", signed_out: "bad", limited: "warn", unknown: "unknown" };
</script>
<script lang="ts">
  // Each account with how much of its plan is used. The Usage menu in the header shows it.
  import { app } from "./state.svelte";
  import BackendMark from "./BackendMark.svelte";
  import { chat } from "./chat.svelte";

  function resets(sec: number | null | undefined): string {
    if (!sec) return "";
    const ms = sec * 1000 - Date.now();
    if (ms <= 0) return "";
    const h = Math.round(ms / 3_600_000);
    return h >= 48 ? `resets in ${Math.round(h / 24)} days` : h >= 1 ? `resets in ${h} h` : `resets in ${Math.max(1, Math.round(ms / 60_000))} min`;
  }
  function ago(ms: number | null | undefined): string {
    if (!ms) return "";
    const m = Math.round((Date.now() - ms) / 60_000);
    return m < 1 ? " (just now)" : m < 60 ? ` (${m} min ago)` : ` (${Math.round(m / 60)} h ago)`;
  }
</script>

<div class="accounts" role="group" aria-label="Accounts">
  {#each app.accounts as a (a.id)}
    {@const h = app.accountHealth(a.id)}
    {@const l = chat.limits[a.id]}
    {@const pct = l?.used_pct}
    <button class="acct" title={pct != null ? `${HEALTH[h]} · ${Math.round(pct)}% of usage used${ago(l?.checked_at)}` : `${HEALTH[h]} · usage shows after its next reply`}
      onclick={() => (app.view = { kind: "settings", section: "accounts" })}>
      <BackendMark kind={a.kind} size={16} />
      <span class="name">{a.name}{#if pct != null && resets(l?.usage_resets_at)}<small>{resets(l?.usage_resets_at)}</small>{/if}</span>
      <span class="used" class:mid={pct != null && pct >= 70} class:high={pct != null && pct >= 90}>{pct != null && h !== "signed_out" ? `${Math.round(pct)}%` : HEALTH[h]}</span>
      <span class="dot {DOT[h]}"></span>
    </button>
  {:else}
    <button class="acct" onclick={() => (app.view = { kind: "settings", section: "accounts" })}>No accounts. Add one in Settings.</button>
  {/each}
</div>

<style>
  .accounts { display: grid; gap: 2px; max-height: 60dvh; overflow-y: auto; }
  .acct { display: flex; align-items: center; gap: 9px; width: 100%; min-height: 38px; padding: 5px 10px; border: 0; border-radius: 9px; background: transparent; color: var(--text); font-size: 13.5px; text-align: left; }
  .acct:hover { background: var(--hover); }
  .name { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 550; }
  small { display: block; color: var(--muted); font-size: 11.5px; font-weight: 400; }
  .used { flex: none; color: var(--muted); font-size: 12.5px; font-variant-numeric: tabular-nums; }
  .mid { color: var(--warn); }
  .high { color: var(--bad); font-weight: 600; }
  .dot { flex: none; }
</style>
