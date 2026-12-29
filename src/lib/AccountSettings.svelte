<script lang="ts">
  // Settings → Accounts: the accounts, whether each is signed in, and the CLI programs Council runs.
  import { ask } from "./ask";
  import { openLayer } from "./layers";
  import { autoClear } from "./flash.svelte";
  import { app } from "./state.svelte";
  import { api, backendLabel, isRemote, type BackendKind } from "./api.svelte";
  import BackendMark from "./BackendMark.svelte";
  import AccountSignIn from "./AccountSignIn.svelte";
  import { signIn } from "./accountSignin/session.svelte";

  let newKind = $state<BackendKind>("claude");
  let newName = $state("");
  let newFolder = $state("");
  let acctErr = $state<string | null>(null);
  autoClear(() => acctErr, () => (acctErr = null));
  let editing = $state<string | null>(null);
  let editName = $state("");
  const signInButtons = $state<Record<string, HTMLButtonElement | null>>({});
  const renameButtons = $state<Record<string, HTMLButtonElement | null>>({});
  /** Escape cancels a rename in its turn: dictation started in the field ends first. */
  const renaming = (field: HTMLElement, id: string) => ({
    destroy: openLayer({ close: () => (editing = null), opener: () => renameButtons[id], within: field }),
  });

  async function addAccount() {
    acctErr = null;
    try {
      await api.accountAdd(newKind, newName, newFolder);
      newName = newFolder = "";
      await app.refreshAccounts();
      void app.refreshStatus();
    } catch (e) {
      acctErr = String(e);
    }
  }
  async function rename(id: string) {
    acctErr = null;
    try {
      await api.accountRename(id, editName);
      editing = null;
      await app.refreshAccounts();
    } catch (e) {
      acctErr = String(e);
    }
  }
  async function remove(id: string, name: string) {
    if (!await ask(`Remove the account "${name}" from Council?`, { ok: "Remove", detail: "Nothing in its folder is touched.", danger: true })) return;
    acctErr = null;
    try {
      await api.accountRemove(id);
      await app.refreshAccounts();
    } catch (e) {
      acctErr = String(e);
    }
  }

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

<div class="row wrap">
  <p class="small muted grow">Council talks to models only through the <code>claude</code> and <code>codex</code> programs, signed in with your own plans.</p>
  <button onclick={() => app.refreshStatus()} disabled={app.checking}>{app.checking ? "Checking…" : "Check again"}</button>
  <button onclick={testAll} disabled={anyRunning || app.checking} title="Sends one tiny message to each account and uses a little of its plan">Test all</button>
</div>
<div class="list">
  {#each app.accounts as a (a.id)}
    {@const s = app.accountStatus[a.id]}
    {@const t = app.tests[a.id]}
    <div class="card">
      <div class="row wrap">
        <BackendMark kind={a.kind} size={20} />
        {#if editing === a.id}
          <input type="text" class="grow" bind:value={editName} aria-label="Account name" use:renaming={a.id}
            onkeydown={(e) => { if (e.key === "Enter") rename(a.id); }} />
          <button class="primary" onclick={() => rename(a.id)}>Save</button>
          <button onclick={() => (editing = null)}>Cancel</button>
        {:else}
          <div class="grow">
            <strong>{a.name}</strong>
            <div class="small muted">{backendLabel(a.kind)} · <span class="mono">{a.folder ?? (a.kind === "claude" ? "default folder (~/.claude)" : "default folder (~/.codex)")}</span></div>
          </div>
          {#if !isRemote}
            {@const out = !!s && !s.signed_in}
            <button bind:this={signInButtons[a.id]} class:primary={out} class:ghost={!out} onclick={() => signIn.reconnect(a)} disabled={signIn.busy}>{out ? "Sign in" : "Sign in again"}</button>
          {/if}
          <button class="ghost" onclick={() => app.runTest(a.id)} disabled={t === "running" || !s?.signed_in} title="Sends one tiny message and uses a little of this account's plan">
            {t === "running" ? "Waiting for reply…" : "Test"}
          </button>
          <button bind:this={renameButtons[a.id]} class="ghost" onclick={() => { editing = a.id; editName = a.name; }}>Rename</button>
          <button class="ghost danger" onclick={() => remove(a.id, a.name)}>Remove</button>
        {/if}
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
      {#if isRemote && s && !s.signed_in && s.fix}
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
    <p class="muted">No accounts yet. Add one below.</p>
  {/each}
</div>
<AccountSignIn back={id => signInButtons[id]?.focus()} />
<details class="how" open={isRemote}>
  <summary class="small muted">Add a folder you already signed in to</summary>
  <div class="card add">
    <div class="row wrap">
      <select bind:value={newKind} aria-label="Kind" class="kind">
        <option value="claude">Claude</option>
        <option value="codex">ChatGPT (Codex)</option>
      </select>
      <input type="text" class="grow" placeholder="Name, e.g. Claude work" bind:value={newName} aria-label="Name" />
      <input type="text" class="grow" placeholder="Folder (empty = default), e.g. ~/.claude-new" bind:value={newFolder} aria-label="Folder" />
      <button class="primary" onclick={addAccount} disabled={!newName.trim()}>Add account</button>
    </div>
  </div>
  <p class="small muted">
    Each account is one CLI config folder. Leave the folder empty for the CLI’s default
    (<span class="mono">~/.claude</span> or <span class="mono">~/.codex</span>).
  </p>
</details>
{#if acctErr}<div class="error-box small">{acctErr}</div>{/if}

<h3>Programs</h3>
<div class="list">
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

<style>
  h3 { margin: 28px 0 10px; padding-top: 16px; border-top: 1px solid var(--border); font-size: 15px; }
  .wrap { flex-wrap: wrap; }
  /* On a phone the buttons go below the name. */
  .wrap > .grow { flex: 1 1 200px; min-width: 0; }
  .list { display: flex; flex-direction: column; gap: 8px; margin: 8px 0; }
  .top { align-items: flex-start; }
  .add { padding: 10px; margin-top: 8px; }
  .kind { width: auto; }
  .how { margin-top: 8px; }
  .how summary { cursor: pointer; }
  .status { margin-top: 6px; display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .error-box { margin-top: 8px; }
  .test { margin-top: 6px; }
  .ok-text { color: var(--ok); }
</style>
