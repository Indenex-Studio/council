<script lang="ts">
  import { ask } from "./ask";
  import { autoClear } from "./flash.svelte";
  // Settings → Backup to GitHub: where, how often, back up now, restore.
  import { onMount } from "svelte";
  import { api, isRemote, onEvent, type BackupEntry, type BackupStatus } from "./api.svelte";
  import { openGithub } from "./openOutside";

  let st = $state<BackupStatus | null>(null);
  let err = $state<string | null>(null);
  autoClear(() => err, () => (err = null));
  let repo = $state("");
  let hours = $state(24);
  let media = $state(true);
  let sync = $state(false);
  let deviceName = $state("");
  let newName = $state("council-backup");
  let busy = $state(false);
  let list = $state<BackupEntry[] | null>(null);
  let showSkipped = $state(false);

  async function load() {
    try {
      st = await api.backupStatus();
      repo = st.repo;
      hours = st.hours;
      media = st.media;
      sync = st.sync;
      deviceName = st.device_name;
    } catch (e) {
      err = String(e);
    }
  }
  onMount(() => {
    void load();
    let off: (() => void) | undefined;
    void onEvent("backup-changed", () => void api.backupStatus().then((s) => (st = s))).then((f) => (off = f));
    return () => off?.();
  });

  async function act(f: () => Promise<unknown>) {
    busy = true;
    err = null;
    try {
      await f();
    } catch (e) {
      err = String(e);
    } finally {
      busy = false;
    }
  }
  const save = () => act(async () => { await api.backupConfigure(repo.trim(), hours, media, sync, deviceName); await load(); });
  const create = () => act(async () => { repo = await api.backupCreateRepo(newName.trim()); await api.backupConfigure(repo, hours, media); await load(); });
  const now = () => act(async () => { await api.backupNow(); await load(); });
  const browse = () => act(async () => { list = await api.backupList(); });
  async function restore(b: BackupEntry) {
    if (!await ask(`Restore the backup from ${new Date(b.at).toLocaleString()}?`, {
      ok: "Restore", danger: true,
      detail: (b.much_less ? "This backup holds much less than an earlier one. " : b.unknown ? "An older Council made this backup, so it may hold less than an earlier one. " : "") + "Council restarts and replaces its chats, projects, Knowledge, settings and project files with that backup. Running workers stop. Your current data is kept in a before-restore folder next to Council's data, so nothing is lost.",
    })) return;
    await act(() => api.backupRestore(b.commit));
  }

  const dirty = $derived(!!st && (repo.trim() !== st.repo || hours !== st.hours || media !== st.media || sync !== st.sync || deviceName.trim() !== st.device_name));
  const size = (b: number) => (b > 1e9 ? `${(b / 1e9).toFixed(1)} GB` : b > 1e6 ? `${(b / 1e6).toFixed(1)} MB` : `${Math.ceil(b / 1e3)} KB`);
</script>

<p class="small muted">Council copies its own data to a <b>private</b> GitHub repository: chats, projects, threads, decisions, Knowledge, settings, and each project's files, visuals and artifacts. Every backup is a commit, so you can go back to any of them. The raw output of workers' tools stays on this computer; the conversations are backed up whole. Shared tools' secret values (their environment settings) are left out; your CLIs' sign-ins are never touched. Uses your <code>gh</code> sign-in.</p>
{#if err}<div class="error-box small">{err}</div>{/if}
{#if st}
  {#if st.state.restored_from}<p class="small ok-text">Restored from backup {st.state.restored_from}.</p>{/if}
  {#if isRemote}
    <p class="small muted">Set up and restore backups in Council on your computer.</p>
  {:else}
    <div class="grid">
      <label class="row small">Repository <input class="grow" type="text" bind:value={repo} placeholder="owner/council-backup" aria-label="Backup repository" /></label>
      {#if !repo.trim()}
        <div class="row small">or <input type="text" bind:value={newName} aria-label="New repository name" class="name" /><button onclick={create} disabled={busy || !newName.trim()}>Create a private repo</button></div>
      {/if}
      <div class="row small wrap">
        <label class="row">Back up <select bind:value={hours} aria-label="How often">
          <option value={0}>only when I ask</option><option value={6}>every 6 hours</option><option value={12}>every 12 hours</option><option value={24}>daily</option><option value={168}>weekly</option>
        </select></label>
        <label class="check"><input type="checkbox" bind:checked={media} /> Include visuals (images, videos, 3D models)</label>
      </div>
      <label class="check top small"><input type="checkbox" bind:checked={sync} disabled={!repo.trim()} /> <span><b>Sync between my computers</b> <span class="muted">Saves about a minute after anything changes and when Council closes; when Council opens, it brings in newer data from your other computer. If both changed, it asks which to keep. Turn this on on each computer with the same repository.</span></span></label>
      <label class="row small">This computer's name <input type="text" bind:value={deviceName} placeholder={st.device} aria-label="This computer's name" class="name" /></label>
      {#if dirty}<div class="row"><button class="primary" onclick={save} disabled={busy}>Save</button></div>{/if}
    </div>
  {/if}
  {#if st.repo}
    <div class="row small wrap status">
      <button onclick={now} disabled={busy || st.running}>{st.running || (busy && !list) ? "Backing up…" : "Back up now"}</button>
      <span class="grow">
        {#if st.state.last_error}<span class="bad-text">Last backup failed: {st.state.last_error}</span>
        {:else if st.state.last_at}Last backup {new Date(st.state.last_at).toLocaleString()} · {st.state.files} files, {size(st.state.bytes)}{#if st.state.last_commit} · <button class="ghost link" onclick={() => openGithub(`https://github.com/${st!.repo}/commit/${st!.state.last_commit}`)}>{st.state.last_commit.slice(0, 7)}</button>{/if}
        {:else}No backup yet.{/if}
      </span>
      {#if !isRemote}<button class="ghost" onclick={browse} disabled={busy}>Restore…</button>{/if}
    </div>
    {#if st.state.skipped.length}
      <div class="small muted">{st.state.skipped.length} file{st.state.skipped.length === 1 ? " or folder was" : "s and folders were"} left out: too large for GitHub, made by a build, or not ordinary files. <button class="ghost link" onclick={() => (showSkipped = !showSkipped)}>{showSkipped ? "Hide" : "Show"}</button></div>
      {#if showSkipped}<ul class="small muted skipped">{#each st.state.skipped as s (s)}<li><code>{s}</code></li>{/each}</ul>{/if}
    {/if}
    {#if list}
      <div class="card backups">
        <div class="row small"><strong class="grow">Backups on GitHub</strong><button class="ghost" onclick={() => (list = null)} aria-label="Close">×</button></div>
        {#each list as b, i (b.commit)}
          <div class="row small brow"><span class="grow">{new Date(b.at).toLocaleString()}{i === 0 ? " (latest)" : ""}<br /><span class="muted">{b.message}</span>{#if b.much_less}<br /><span class="bad-text">Holds much less than an earlier backup</span>{:else if b.unknown}<br /><span class="bad-text">Made by an older Council, so it may hold less than an earlier backup</span>{/if}</span><code class="muted">{b.commit.slice(0, 7)}</code><button onclick={() => restore(b)} disabled={busy}>Restore this</button></div>
        {:else}<p class="small muted">No backups yet.</p>{/each}
      </div>
    {/if}
  {/if}
{/if}

<style>
  .grid { display: flex; flex-direction: column; gap: 8px; margin: 8px 0; }
  .wrap { flex-wrap: wrap; }
  .name { width: 14rem; }
  select { width: auto; }
  .status { margin-top: 6px; }
  .link { color: var(--accent); padding: 0; }
  .bad-text { color: var(--bad); }
  .top { align-items: flex-start; }
  .check { display: flex; gap: 8px; }
  .ok-text { color: var(--ok); }
  .backups { margin-top: 8px; display: flex; flex-direction: column; gap: 4px; max-height: 320px; overflow: auto; padding: 10px 12px; }
  .brow { border-top: 1px solid var(--border); padding-top: 4px; }
  .skipped { margin: 4px 0; }
</style>
