<script lang="ts">
  import { app } from "./state.svelte";
  import AccountStrip from "./AccountStrip.svelte";
  import { chat } from "./chat.svelte";

  function openChat(id: string | null) {
    app.view = { kind: "ask" };
    void chat.open(id);
  }
</script>

<nav class="sidebar" aria-label="Main">
  <div class="brand row">
    <span class="logo" aria-hidden="true"><span></span><span></span></span>
    <strong>Council</strong>
  </div>

  <button class="item" class:active={app.view.kind === "ask" && !chat.view} onclick={() => openChat(null)}>
    <span class="icon" aria-hidden="true">✦</span> Ask
  </button>
  {#if chat.recent.length}
    <div class="recent">
      {#each chat.recent.slice(0, 12) as c (c.id)}
        <button class="item sub" class:active={app.view.kind === "ask" && chat.view?.chat.id === c.id} onclick={() => openChat(c.id)} title={c.title}>
          <span class="icon small" aria-hidden="true">{c.kind === "group" ? "⁂" : "·"}</span>
          <span class="t">{c.title || "Untitled"}</span>
        </button>
      {/each}
    </div>
  {/if}

  <div class="section row">
    <span class="grow">Projects</span>
    <button class="ghost tiny" disabled title="Projects arrive in milestone 5">+ New</button>
  </div>
  <p class="empty small muted">No projects yet.</p>

  <div class="spacer"></div>

  <button class="item" class:active={app.view.kind === "artifacts"} onclick={() => (app.view = { kind: "artifacts" })}>
    <span class="icon" aria-hidden="true">◫</span> Artifacts
  </button>
  <button class="item" class:active={app.view.kind === "setup"} onclick={() => (app.view = { kind: "setup" })}>
    <span class="icon" aria-hidden="true">✓</span> Check setup
  </button>
  <button class="item" class:active={app.view.kind === "settings"} onclick={() => (app.view = { kind: "settings" })}>
    <span class="icon" aria-hidden="true">⚙</span> Settings
  </button>

  <AccountStrip />
</nav>

<style>
  .sidebar {
    background: var(--sidebar);
    border-right: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    padding: 12px 8px 8px;
    gap: 2px;
    min-width: 0;
    overflow: auto;
  }
  .brand { padding: 4px 8px 14px; font-size: 15px; }
  .logo { position: relative; width: 22px; height: 16px; }
  .logo span { position: absolute; top: 0; width: 16px; height: 16px; border-radius: 50%; }
  .logo span:first-child { left: 0; background: var(--claude); }
  .logo span:last-child { left: 7px; background: var(--codex); opacity: 0.85; }
  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    border: none;
    background: transparent;
    text-align: left;
    padding: 6px 10px;
    border-radius: 6px;
    width: 100%;
  }
  .item.active { background: var(--selected); font-weight: 600; }
  .icon { width: 16px; text-align: center; color: var(--muted); }
  .recent { display: flex; flex-direction: column; gap: 1px; margin: 2px 0 4px; }
  .sub { font-size: 13px; padding: 4px 10px 4px 14px; }
  .t { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; min-width: 0; }
  .section { padding: 14px 10px 4px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .tiny { padding: 0 6px; font-size: 12px; text-transform: none; letter-spacing: 0; }
  .empty { margin: 2px 10px; }
  .spacer { flex: 1; }
</style>
