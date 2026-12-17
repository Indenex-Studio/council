<script lang="ts">
  import { app } from "./state.svelte";
  import AccountStrip from "./AccountStrip.svelte";
</script>

<nav class="sidebar" aria-label="Main">
  <div class="brand row">
    <span class="logo" aria-hidden="true"><span></span><span></span></span>
    <strong>Council</strong>
  </div>

  <button class="item" class:active={app.view.kind === "ask"} onclick={() => (app.view = { kind: "ask" })}>
    <span class="icon" aria-hidden="true">✦</span> Ask
  </button>

  <div class="section row">
    <span class="grow">Projects</span>
    <button class="ghost tiny" disabled title="Projects arrive in milestone 5">+ New</button>
  </div>
  <p class="empty small muted">No projects yet.</p>

  <div class="spacer"></div>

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
  .section { padding: 14px 10px 4px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--muted); }
  .tiny { padding: 0 6px; font-size: 12px; text-transform: none; letter-spacing: 0; }
  .empty { margin: 2px 10px; }
  .spacer { flex: 1; }
</style>
