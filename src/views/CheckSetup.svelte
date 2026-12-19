<script lang="ts">
  import { app } from "../lib/state.svelte";
  import { backendLabel } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";

  function fmtExpiry(iso: string | null): string {
    if (!iso) return "";
    const d = new Date(iso);
    if (isNaN(d.getTime())) return "";
    const days = Math.round((d.getTime() - Date.now()) / 86_400_000);
    const when = d.toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" });
    return days < 0 ? `sign-in ended ${when}` : `sign-in ends ${when} (${days} day${days === 1 ? "" : "s"})`;
  }
  async function testAll() {
    await Promise.all(app.accounts.filter((a) => app.accountStatus[a.id]?.signed_in).map((a) => app.runTest(a.id)));
  }
  const anyRunning = $derived(Object.values(app.tests).some((t) => t === "running"));
</script>

<div class="page">
  <div class="row">
    <div class="grow">
      <h1>Check setup</h1>
      <p class="muted">Council talks to models only through the <code>claude</code> and <code>codex</code> programs, signed in with your own plans.</p>
    </div>
    <button onclick={() => app.refreshStatus()} disabled={app.checking}>{app.checking ? "Checking…" : "Check again"}</button>
  </div>

  <h2>Programs</h2>
  <div class="list">
    {#if app.isolationError !== undefined}
      <div class="card">
        <strong>Local worker isolation</strong>
        {#if app.isolationError}
          <div class="error-box small">{app.isolationError}</div>
        {:else}
          <span class="small">✓ Bubblewrap created a private writable temporary filesystem.</span>
        {/if}
      </div>
    {/if}
    {#each app.clis as c (c.kind)}
      <div class="card row top">
        <BackendMark kind={c.kind} size={20} />
        <div class="grow">
          <div class="row"><strong><code>{c.kind}</code></strong> <span class="dot {c.version ? 'ok' : 'bad'}"></span>
            <span class="small">{c.version ?? "Not working"}</span></div>
          {#if c.path}<div class="small muted mono">{c.path}</div>{/if}
          {#if c.error}<div class="error-box small">{c.error}{#if c.fix}<br />{c.fix}{/if}</div>{/if}
        </div>
      </div>
    {:else}
      <p class="muted">{app.checking ? "Checking…" : "Not checked yet."}</p>
    {/each}
  </div>

  <div class="row head">
    <h2 class="grow">Accounts</h2>
    <button onclick={testAll} disabled={anyRunning || app.checking}>Send a test prompt to each</button>
  </div>
  <p class="small muted">Sign-in status is free to check. A test prompt sends one tiny message (“Reply with exactly the word: ok”) and uses a little of that account’s plan.</p>
  <div class="list">
    {#each app.accounts as a (a.id)}
      {@const s = app.accountStatus[a.id]}
      {@const t = app.tests[a.id]}
      <div class="card">
        <div class="row">
          <BackendMark kind={a.kind} size={20} />
          <div class="grow">
            <strong>{a.name}</strong>
            <span class="small muted">· {backendLabel(a.kind)} · <span class="mono">{a.folder ?? (a.kind === "claude" ? "default folder (~/.claude)" : "default folder (~/.codex)")}</span></span>
          </div>
          <button onclick={() => app.runTest(a.id)} disabled={t === "running" || !s?.signed_in}>
            {t === "running" ? "Waiting for reply…" : "Test prompt"}
          </button>
        </div>
        <div class="status small">
          {#if !s}
            <span class="dot unknown"></span> <span class="muted">{app.checking ? "Checking…" : "Not checked"}</span>
          {:else if s.signed_in}
            <span class="dot ok"></span> Signed in
            {#if s.email}<span class="muted">as {s.email}</span>{/if}
            {#if s.detail}<span class="muted">· {s.detail}</span>{/if}
            {#if s.expires_at}<span class="muted">· {fmtExpiry(s.expires_at)}</span>{/if}
          {:else}
            <span class="dot bad"></span> <span>{s.error ?? "Not signed in"}</span>
          {/if}
        </div>
        {#if s && !s.signed_in && s.fix}
          <div class="error-box small">{s.fix}</div>
        {/if}
        {#if t && t !== "running"}
          {#if t.ok}
            <div class="small test ok-text">✓ Replied “{t.reply.trim().slice(0, 80)}” in {(t.elapsed_ms / 1000).toFixed(1)} s</div>
          {:else}
            <div class="error-box small">
              {#if t.error === "usage_limit"}<strong>Usage limit reached.</strong>{:else if t.error === "not_signed_in"}<strong>Not signed in.</strong>{:else}<strong>Test failed.</strong>{/if}
              {t.message ?? ""}
              {#if t.fix}<br />{t.fix}{/if}
            </div>
          {/if}
        {/if}
      </div>
    {:else}
      <p class="muted">No accounts yet. Add them in Settings.</p>
    {/each}
  </div>
</div>

<style>
  .list { display: flex; flex-direction: column; gap: 8px; }
  .top { align-items: flex-start; }
  .head { margin-top: 8px; }
  .head h2 { margin-bottom: 0; }
  .status { margin-top: 6px; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .error-box { margin-top: 8px; }
  .test { margin-top: 6px; }
  .ok-text { color: var(--ok); }
</style>
