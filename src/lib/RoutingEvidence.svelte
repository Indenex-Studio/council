<script lang="ts">
  import { app } from "./state.svelte";
  import type { Provider, Snapshot, Usage } from "./orchestration";

  let { data, provider, accountId }: {
    data: Snapshot; provider?: Provider; accountId?: string | null;
  } = $props();

  type Reading = number | null | undefined;
  const validPct = (v: Reading): v is number => typeof v === "number" && v >= 0 && v <= 100;
  const validTime = (ms: Reading): ms is number => typeof ms === "number" && ms > 0 && ms <= 8.64e15;
  const time = (ms: Reading) => validTime(ms) ? new Date(ms).toLocaleString() : "unknown";
  const count = (n: Reading) => n != null && Number.isSafeInteger(n) && n >= 0 ? n.toLocaleString() : "unknown";
  const account = (id: string | null) => app.accounts.find(a => a.id === id)?.name ?? id ?? "unknown account";

  const observations = $derived.by(() => {
    const groups = new Map<string, Usage[]>();
    for (const u of data.usage) {
      if ((provider && u.provider !== provider) || (accountId && u.account_id !== accountId)) continue;
      const key = JSON.stringify([u.provider, u.account_id]);
      if (!groups.has(key)) groups.set(key, []);
      groups.get(key)!.push(u);
    }
    return [...groups.values()].map(group =>
      group.sort((a, b) => (b.observed_at_ms ?? 0) - (a.observed_at_ms ?? 0)));
  });

  let now = $state(Date.now());
  $effect(() => {
    // Expire a visible balance even if no new event arrives at reset.
    const resets = data.usage.flatMap(u => [u.reset_at_ms, u.weekly_reset_at_ms])
      .filter((t): t is number => validTime(t) && t > now);
    if (!resets.length) return;
    const next = Math.min(...resets);
    const timer = setTimeout(() => { now = Date.now(); }, Math.min(2147483647, Math.max(1, next - Date.now())));
    return () => clearTimeout(timer);
  });

  // Compare only two distinct, dated samples within the same reset window.
  // Never treat an unknown balance as 0% or estimate quota from token counts.
  function trend(latest: Usage, previous: Usage | undefined, weekly: boolean) {
    const balance = weekly ? "weekly_remaining_pct" : "remaining_pct";
    const reset = weekly ? "weekly_reset_at_ms" : "reset_at_ms";
    const now = latest[balance], before = previous?.[balance];
    if (!previous || !validPct(now) || !validPct(before) || !validTime(latest[reset]) ||
        latest[reset] !== previous[reset] || !validTime(latest.observed_at_ms) ||
        !validTime(previous.observed_at_ms) || latest.observed_at_ms <= previous.observed_at_ms ||
        latest.observed_at_ms >= latest[reset]) return "unknown";
    const delta = Number((now - before).toFixed(2));
    return (delta > 0 ? "+" : "") + delta + " pp";
  }
</script>

{#if !accountId}
  <details>
    <summary>Agent decisions ({data.agents.length})</summary>
    {#each data.agents as agent}
      <div class="sample small">
        <strong>{account(agent.account_id)} · {agent.provider}</strong> · <code>{agent.thread_id}</code>
        <div>Requested · {agent.requested_model ?? "unknown"} &nbsp; Confirmed · {agent.confirmed_model ?? "unknown"}</div>
        <div>Requested effort · {agent.effort ?? "unknown"} &nbsp; Confirmed effort · {agent.confirmed_effort ?? "unknown"}</div>
        <div>Requested speed · {agent.speed ?? "unknown"}</div>
        <div class="muted">{agent.reason || "No reason reported."}</div>
      </div>
    {:else}
      <p class="small muted">No agent decisions reported.</p>
    {/each}
  </details>
{/if}

<section aria-label="Account usage">
  <h3>Account usage</h3>
  {#each observations as group}
    {@const owner = group[0]}
    {@const tokens = group.find(u => u.input_tokens != null || u.output_tokens != null)}
    <div class="sample small">
      <strong>{account(owner.account_id)} · {owner.provider}</strong>
      {#each [false, true] as weekly}
        {@const [latest, previous] = group.filter(u => weekly ?
          u.weekly_remaining_pct != null || u.weekly_reset_at_ms != null : u.remaining_pct != null || u.reset_at_ms != null)}
        {@const pct = weekly ? latest?.weekly_remaining_pct : latest?.remaining_pct}
        {@const reset = weekly ? latest?.weekly_reset_at_ms : latest?.reset_at_ms}
        {@const expired = validTime(reset) && reset <= now}
        <div class="window">
          <span>{weekly ? "Weekly" : "Window"} remaining · <strong>{!expired && validPct(pct) ? pct + "%" : "unknown"}</strong></span>
          <span>Change · {!expired && latest ? trend(latest, previous, weekly) : "unknown"}</span>
          <span>Reset · {time(reset)}{expired ? " (past)" : ""}</span>
        </div>
        {#if latest}<div class="muted">Observed · {time(latest.observed_at_ms)}</div>{/if}
      {/each}
      <div class="muted">Input tokens · {count(tokens?.input_tokens)} &nbsp; Output tokens · {count(tokens?.output_tokens)}
        {#if tokens} · {tokens.basis === "turn" ? "turn" : tokens.basis === "session_total" ? "session total" : "basis unknown"} · {time(tokens.observed_at_ms)}{/if}
      </div>
    </div>
  {:else}
    <p class="small muted">Remaining usage, trends and resets are unknown.</p>
  {/each}
  {#if observations.length}
    <div class="small muted">Change is in percentage points (pp) since the previous reading in the same window.</div>
  {/if}
</section>

{#if !accountId}
  <details>
    <summary>Benchmark summary</summary>
    {#each data.benchmark ?? [] as row}
      <div class="sample small">
        <strong>{row.config} · {row.phase}</strong> · injection {row.injection}
        <div>Verified · {count(row.verified)} &nbsp; Failed · {count(row.failed)} &nbsp; Abandoned · {count(row.abandoned)}</div>
        <div>Median time to verification ·
          {row.failed === 0 && row.abandoned === 0 && row.verified > 0 && typeof row.verified_ms === "number" &&
            Number.isFinite(row.verified_ms) && row.verified_ms >= 0 ? row.verified_ms + " ms" : "unknown"}
        </div>
      </div>
    {:else}
      <p class="small muted">No benchmark results reported.</p>
    {/each}
  </details>
{/if}

<style>
  summary { cursor: pointer; font-weight: 600; }
  h3 { font-size: inherit; margin: 0; }
  .sample { border-top: 1px solid var(--border); padding: 8px 0; font-variant-numeric: tabular-nums; }
  .window { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 150px), 1fr)); gap: 4px; margin: 4px 0; }
  p { margin: 6px 0; }
</style>
