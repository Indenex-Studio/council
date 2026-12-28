<script lang="ts">
  import { autoClear } from "../lib/flash.svelte";
  import { app, applyTheme } from "../lib/state.svelte";
  import { THEMES, GROUPS, resolveTheme, type Theme } from "../lib/themes";
  import { api, backendLabel, inTauri, isRemote, type BackendKind, type McpServer, type Settings } from "../lib/api.svelte";
  import BackendMark from "../lib/BackendMark.svelte";
  import { updates } from "../lib/updates.svelte";
  import RemoteSettings from "../lib/RemoteSettings.svelte";
  import BackupSettings from "../lib/BackupSettings.svelte";
  import DeviceSettings from "../lib/DeviceSettings.svelte";
  import VoiceSettings from "../lib/VoiceSettings.svelte";
  import RoutingPanel from "../lib/RoutingPanel.svelte";
  import DispatchHolds from "../lib/DispatchHolds.svelte";
  import { FONTS, applyLook } from "../lib/fonts";
  import { notify, askNotifications } from "../lib/remote.svelte";
  import OptimizationSettings from "../lib/optimization/SettingsPanel.svelte";

  // Local editable copy; saved with the Save button.
  let draft = $state<Settings | null>(null);
  let allowText = $state("");
  let sitesText = $state("");
  // "https://www.Example.com/docs" → "example.com"; "*.x.com" kept.
  const site = (l: string) => l.trim().toLowerCase().replace(/^[a-z]+:\/\//, "").replace(/[/?#].*$/, "").replace(/:\d+$/, "").replace(/^www\./, "").replace(/\.$/, "");
  let saveMsg = $state<string | null>(null);
  let saveErr = $state<string | null>(null);

  $effect(() => {
    if (!draft && app.settings) {
      draft = structuredClone($state.snapshot(app.settings));
      allowText = draft.command_allowlist.join("\n");
      sitesText = (draft.allowed_sites ?? []).join("\n");
      baseline = current();
    }
  });

  async function save() {
    if (!draft) return;
    saveErr = saveMsg = null;
    const s: Settings = { ...$state.snapshot(draft), command_allowlist: allowText.split("\n").map((l) => l.trim()).filter(Boolean), allowed_sites: [...new Set(sitesText.split("\n").map(site).filter(Boolean))] };
    try {
      await app.saveSettings(s);
      saveMsg = "Saved.";
      baseline = current();
      void app.refreshStatus();
    } catch (e) {
      saveErr = String(e);
    }
  }


  // ---- sections ----
  const TABS = [
    { id: "general", label: "General", icon: "⚙" },
    { id: "accounts", label: "Accounts", icon: "◉" },
    { id: "workers", label: "Workers", icon: "⚒" },
    { id: "routing", label: "Model routing", icon: "⇄" },
    ...(!isRemote ? [{ id: "optimization", label: "Optimization", icon: "▥" }] as const : []),
    { id: "rules", label: "Rules", icon: "§" },
    { id: "tools", label: "Shared tools", icon: "⛭" },
    { id: "github", label: "Git and GitHub", icon: "⑂" },
    { id: "backup", label: "Backup", icon: "⛁" },
    { id: "devices", label: "Devices", icon: "🖥" },
    { id: "voice", label: "Voice to text", icon: "🎙" },
    { id: "remote", label: "Council Remote", icon: "📱" },
    { id: "updates", label: "Updates and privacy", icon: "↻" },
  ] as const;
  type Tab = (typeof TABS)[number]["id"];
  /** Sections edited through the Save bar (the others save as you go). */
  const DRAFT_TABS: string[] = ["general", "workers", "rules", "tools", "github", "updates"];
  const stored = (() => {
    try {
      return localStorage.getItem("council.settingsTab");
    } catch {
      return null;
    }
  })();
  let tab = $state<Tab>(TABS.some((t) => t.id === stored) ? (stored as Tab) : "general");
  // A shell shortcut targets the existing editor without changing the saved settings tab.
  $effect(() => {
    const target = app.view.kind === "settings" && app.view.appearance;
    if (!target) return;
    tab = TABS.find(t => String(t.id) === "appearance")?.id ?? "general";
    const frame = requestAnimationFrame(() => {
      document.querySelector<HTMLElement>(target === "type" ? ".settings .fonts button, .settings input[type=range]" : ".settings .seg button, .settings [role=radio]")?.focus();
    });
    return () => cancelAnimationFrame(frame);
  });
  function pick(t: Tab) {
    if (app.view.kind === "settings" && app.view.appearance) app.view = { kind: "settings" };
    tab = t;
    saveMsg = saveErr = null;
    try {
      localStorage.setItem("council.settingsTab", t);
    } catch {
      /* private window */
    }
  }
  const current = () => (draft ? JSON.stringify({ ...$state.snapshot(draft), command_allowlist: allowText.split("\n").map((l) => l.trim()).filter(Boolean), allowed_sites: [...new Set(sitesText.split("\n").map(site).filter(Boolean))] }) : "");
  let baseline = $state("");
  const dirty = $derived(!!draft && baseline !== "" && current() !== baseline);
  // Font, text size and zoom show as you change them; Discard (or leaving unsaved) puts them back.
  $effect(() => {
    if (draft) applyLook({ font: draft.font, text_size: draft.text_size, ui_zoom: draft.ui_zoom });
  });
  $effect(() => () => {
    if (app.settings) applyLook(app.settings);
  });
  function discard() {
    if (!app.settings) return;
    draft = structuredClone($state.snapshot(app.settings));
    allowText = draft.command_allowlist.join("\n");
    sitesText = (draft.allowed_sites ?? []).join("\n");
    baseline = current();
  }

  // ---- theme (applied and saved on click, apart from the Save bar) ----
  type ThemePatch = Partial<Pick<Settings, "theme" | "theme_light" | "theme_dark">>;
  const followSystem = $derived(draft?.theme === "system");
  const shown = $derived(draft ? resolveTheme(draft) : null);
  async function setTheme(patch: ThemePatch) {
    if (!draft || !app.settings) return;
    Object.assign(draft, patch);
    applyTheme(draft);
    try {
      const b = JSON.parse(baseline);
      Object.assign(b, patch);
      baseline = JSON.stringify(b);
    } catch {
      /* no baseline yet */
    }
    try {
      await app.saveSettings({ ...$state.snapshot(app.settings), ...patch });
    } catch (e) {
      saveErr = String(e);
    }
  }
  const themesIn = (g: string) => THEMES.filter((t) => t.group === g);
  function pickTheme(t: Theme) {
    if (!followSystem) void setTheme({ theme: t.id });
    else void setTheme(t.dark ? { theme_dark: t.id } : { theme_light: t.id });
  }
  /** Role of a theme in the current choice, for its card's badge. */
  function themeRole(t: Theme): string | null {
    if (!draft) return null;
    if (!followSystem) return shown?.id === t.id ? "In use" : null;
    // Resolved, so a removed theme still in settings badges its fallback.
    if (t.id === resolveTheme({ ...draft, theme: "light" }).id) return "Light";
    if (t.id === resolveTheme({ ...draft, theme: "dark" }).id) return "Dark";
    return null;
  }

  // ---- shared tools (MCP servers) ----
  let candidates = $state<McpServer[] | null>(null);
  let toolErr = $state<string | null>(null);
  let newTool = $state({ name: "", where: "" });

  async function importFromCodex() {
    toolErr = null;
    try {
      const have = new Set(draft?.mcp_servers.map((m) => m.name));
      candidates = (await api.mcpImportCandidates()).filter((c) => !have.has(c.name));
      if (candidates.length === 0) toolErr = "Nothing new to import from Codex.";
    } catch (e) {
      toolErr = String(e);
    }
  }
  function addTool(m: McpServer) {
    if (!draft) return;
    draft.mcp_servers = [...draft.mcp_servers, m];
    candidates = candidates?.filter((c) => c.name !== m.name) ?? null;
  }
  function addManual() {
    const w = newTool.where.trim();
    const isUrl = /^https?:\/\//.test(w);
    const parts = w.split(/\s+/).filter(Boolean);
    addTool({ name: newTool.name.trim(), command: isUrl ? null : (parts[0] ?? null), args: isUrl ? [] : parts.slice(1), env: {}, url: isUrl ? w : null, enabled: true });
    newTool = { name: "", where: "" };
  }

  // ---- accounts ----
  let newKind = $state<BackendKind>("claude");
  let newName = $state("");
  let newFolder = $state("");
  let acctErr = $state<string | null>(null);
  autoClear(() => acctErr, () => (acctErr = null));
  let editing = $state<string | null>(null);
  let editName = $state("");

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
    if (!confirm(`Remove the account "${name}" from Council? Nothing in its folder is touched.`)) return;
    acctErr = null;
    try {
      await api.accountRemove(id);
      await app.refreshAccounts();
    } catch (e) {
      acctErr = String(e);
    }
  }
</script>

<div class="page settings">
  <div class="cq">
  <h1>Settings</h1>
  <div class="layout">
    <nav class="tabs" aria-label="Settings sections">
      {#each TABS as t (t.id)}
        <button class="ghost tab" class:on={tab === t.id} onclick={() => pick(t.id)} aria-current={tab === t.id ? "page" : undefined}><span class="ic" aria-hidden="true">{t.icon}</span> {t.label}</button>
      {/each}
    </nav>
    <section class="body">
      {#if tab !== "optimization"}
        <h2 class="title">{TABS.find((t) => t.id === tab)?.label}</h2>
      {/if}
      {#if tab === "accounts"}
  <p class="small muted">
    Each account is one CLI config folder. Leave the folder empty for the CLI’s default
    (<span class="mono">~/.claude</span> or <span class="mono">~/.codex</span>). To add a second Claude account, sign in once in a terminal with
    <code>CLAUDE_CONFIG_DIR=~/.claude-new claude</code>, then add <span class="mono">~/.claude-new</span> here.
  </p>
  <div class="list">
    {#each app.accounts as a (a.id)}
      <div class="card row">
        <BackendMark kind={a.kind} size={20} />
        {#if editing === a.id}
          <input type="text" class="grow" bind:value={editName} aria-label="Account name"
            onkeydown={(e) => { if (e.key === "Enter") rename(a.id); if (e.key === "Escape") editing = null; }} />
          <button class="primary" onclick={() => rename(a.id)}>Save</button>
          <button onclick={() => (editing = null)}>Cancel</button>
        {:else}
          <div class="grow">
            <strong>{a.name}</strong>
            <div class="small muted">{backendLabel(a.kind)} · <span class="mono">{a.folder ?? "default folder"}</span></div>
          </div>
          <button class="ghost" onclick={() => { editing = a.id; editName = a.name; }}>Rename</button>
          <button class="ghost danger" onclick={() => remove(a.id, a.name)}>Remove</button>
        {/if}
      </div>
    {/each}
  </div>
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
  {#if acctErr}<div class="error-box small">{acctErr}</div>{/if}

      {:else if tab === "remote"}
  {#if isRemote}
    <p class="small muted">You're on a paired device. Turn Council Remote on or off, pair devices and remove them in Council on your computer.</p>
    {#if notify.supported}
      <p class="small">
        {#if notify.permission === "granted"}Notifications are on for this device while Council is open in the background.
        {:else if notify.permission === "denied"}Notifications are blocked for this site in your browser's settings.
        {:else}<button onclick={askNotifications}>Turn on notifications</button> when a worker needs you or finishes (while Council is open in the background).{/if}
      </p>
      <p class="small muted">On iPhone, add Council to your Home Screen first (Share → Add to Home Screen), then turn notifications on from there.</p>
    {/if}
  {:else}
    <RemoteSettings />
  {/if}

      {:else if tab === "optimization" && !isRemote}
        <OptimizationSettings />
      {:else if tab === "routing"}
        <RoutingPanel settings={!isRemote} />
      {:else if tab === "voice"}
        <VoiceSettings />
      {:else if tab === "backup"}
        <BackupSettings />
      {:else if tab === "devices"}
        <DeviceSettings />
      {:else if draft}
        {#if tab === "general"}
    <div class="grid">
      <label for="un">Your name<span class="small muted block">Labels your messages in worker histories.</span></label>
      <input id="un" type="text" bind:value={draft.user_name} />
      <span>Notifications</span>
      <label class="check"><input type="checkbox" bind:checked={draft.notifications} /> Desktop notification when a worker needs me or finishes</label>
      <span>Theme</span>
      <div>
        <div class="seg" role="radiogroup" aria-label="Theme mode">
          <button role="radio" aria-checked={followSystem} class:on={followSystem} onclick={() => setTheme({ theme: "system" })}>Follow system</button>
          <button role="radio" aria-checked={!followSystem} class:on={!followSystem} onclick={() => shown && setTheme({ theme: shown.id })}>One theme</button>
        </div>
        <p class="small muted hint">{followSystem ? "Pick one light and one dark theme; Council switches with your desktop." : "Click a theme to use it all the time."} Changes apply and save at once.</p>
      </div>
    </div>
    <div class="themes">
      <div class="row theme-tools">
        <span class="small muted">{THEMES.length} themes{#if shown} · showing {shown.name}{/if}</span>
      </div>
      {#each GROUPS as g (g.id)}
        {@const list = themesIn(g.id)}
        {#if list.length}
        <h4 class="small muted">{g.label} <span class="count">{list.length}</span></h4>
        <div class="swatches">
          {#each list as t (t.id)}
            {@const role = themeRole(t)}
            {@const k = t.tokens}
            <button class="swatch" class:on={!!role} aria-pressed={!!role} title={t.name} onclick={() => pickTheme(t)}
              style="--s-bg:{k.bg};--s-surface:{k.surface};--s-sidebar:{k.sidebar};--s-border:{k.border};--s-text:{k.text};--s-muted:{k.muted};--s-accent:{k.accent};--s-ok:{k.ok};--s-bad:{k.bad}">
              <span class="mini" aria-hidden="true">
                <span class="mini-side"><i></i><i></i><i></i></span>
                <span class="mini-main">
                  <span class="mini-card"><b>Aa</b><span class="mini-line"></span><span class="mini-line short"></span></span>
                  <span class="mini-row"><span class="mini-btn"></span><span class="mini-dot ok"></span><span class="mini-dot bad"></span></span>
                </span>
              </span>
              <span class="swatch-name">{t.name}{#if role}<span class="badge">{role}</span>{/if}</span>
            </button>
          {/each}
        </div>
        {/if}
      {/each}
    </div>
          <h3>Reading</h3>
          <div class="fonts" role="radiogroup" aria-label="Font">
            {#each FONTS as f (f.id)}
              <button type="button" class="fontcard" class:on={draft.font === f.id} role="radio" aria-checked={draft.font === f.id} onclick={() => (draft!.font = f.id)} style="font-family: {f.stack}">
                <span class="fname">{f.label}</span>
                <span class="fsample">The quick brown fox jumps over 0Oo 1lI</span>
                <span class="small muted fnote">{f.note}</span>
              </button>
            {/each}
          </div>
          <div class="grid sizes">
            <label for="ts">Message text size</label>
            <div class="row small"><input id="ts" type="range" min="12" max="22" step="1" bind:value={draft.text_size} /> <span class="val">{draft.text_size} px</span></div>
            {#if !isRemote}
              <label for="zm">Zoom (whole window)</label>
              <div class="row small"><input id="zm" type="range" min="70" max="175" step="5" bind:value={draft.ui_zoom} /> <span class="val">{draft.ui_zoom}%</span><button class="ghost small" onclick={() => (draft!.ui_zoom = 100)} disabled={draft.ui_zoom === 100}>Reset</button></div>
            {/if}
            <span>Replies</span>
            <label class="check"><input type="checkbox" bind:checked={draft.chunked_replies} /> Ask models for short, skimmable replies: the answer first, then small sections, bullets and bold key points</label>
          </div>
          <div class="preview card" style="font-size: {draft.text_size}px">
            <strong>Preview.</strong> Loot rolls once per drop, weighted by zone level. <strong>Legendaries</strong> only drop from bosses, so world drops never feel like a jackpot.
          </div>

          <h3>Programs</h3>
    <div class="grid">
      <label for="cp">Claude Code path</label>
      <input id="cp" type="text" placeholder="Empty = find claude on PATH" bind:value={draft.claude_path} />
      <label for="xp">Codex path</label>
      <input id="xp" type="text" placeholder="Empty = find codex on PATH" bind:value={draft.codex_path} />
      <label for="cm">Claude model{#if /^\s*opus(\[1m\])?\s*$/i.test(draft.claude_model)}<span class="small muted block">opus starts Opus 5.6 (claude-opus-5-6). Enter an exact ID to keep another version.</span>{/if}</label>
      <input id="cm" type="text" placeholder="Empty = Claude Code’s default (e.g. opus, claude-opus-5-5, sonnet)" bind:value={draft.claude_model} />
      <label for="xm">Codex model</label>
      <input id="xm" type="text" placeholder="Empty = Codex’s default" bind:value={draft.codex_model} />
    </div>

        {:else if tab === "workers"}
    <div class="grid">
      <label for="mw">Workers at once</label>
      <input id="mw" type="number" min="1" max="64" bind:value={draft.max_workers} class="narrow" />
      <label for="hb">Check on workers every<span class="small muted block">Council itself looks for stalled workers, work that isn't on GitHub, and follow-ups the coordinator scheduled, and wakes the coordinator only when there's something to act on. 0 = off.</span></label>
      <div class="row small"><input id="hb" type="number" min="0" max="1440" bind:value={draft.heartbeat_minutes} class="narrow" /> minutes · stalled after <input type="number" min="5" max="1440" bind:value={draft.stall_minutes} class="narrow" /> minutes without progress</div>
      <span>After a restart</span>
      <label class="check"><input type="checkbox" bind:checked={draft.resume_after_restart} /> Resume the workers Council was running when it closed (otherwise they wait for you to press Resume)</label>
      <span>Handoffs</span>
      <label class="check"><input type="checkbox" bind:checked={draft.autonomous_handoffs} /> Hand off finished work by itself: an independent read-only reviewer checks each finished commit, failed reviews go back to the worker to fix (up to 2 times, or the task's retry limit), and passed work is marked done so the work waiting on it starts. Council asks the coordinator and you only when it runs out of corrections or reviewers. Local and Codex cloud workers (cloud work is reviewed on this computer); approvals, publishing and visual sign-offs are unchanged</label>
      <span>Cloud first</span>
      <label class="check"><input type="checkbox" bind:checked={draft.cloud_first} /> Run the coordinator's new work as Codex cloud tasks. Work stays on this computer only when it needs it: a GPU, artwork or graphical work, desktop-only apps or hardware (Blender, Gaea, Xcode, a USB device…), reviews, or when the coordinator asks for this computer, a model or a device. When every Codex account is at the limit below, work runs here</label>
      <span>Cloud overflow</span>
      <div class="col">
        <label class="check"><input type="checkbox" bind:checked={draft.cloud_overflow} /> When every worker slot on this computer is busy, move waiting work to a Codex cloud task instead of letting it wait. Only new, writable work in a project on GitHub moves (not reviews, graphical work, work with a chosen model or another computer); it keeps its branch and is reviewed and handed off like any cloud worker</label>
        <div class="row small">At most <input type="number" min="1" max="32" bind:value={draft.cloud_overflow_limit} class="narrow" disabled={!draft.cloud_overflow && !draft.cloud_first} /> cloud tasks at once per Codex account</div>
        <div class="row small">Start a new Codex cloud task only while fewer than <input type="number" min="1" max="64" bind:value={draft.cloud_task_limit} class="narrow" /> run on its account; the rest wait their turn. When Codex refuses one anyway, it stays in the cloud queue and Council tries it again after a cooldown (up to 12 times, then it waits for you). Work never moves to this computer for this</div>
      </div>
      <span>Model choice</span>
      <label class="check"><input type="checkbox" bind:checked={draft.adaptive_routing} /> Learn from finished work: for routed tasks, prefer the model and effort that have needed the fewest corrections in this project (after three finished tasks each)</label>
      <span>Coordinator</span>
      <label class="check"><input type="checkbox" bind:checked={draft.coordinator_delegates} /> The coordinator delegates: decline its own requests to change files or run commands (it starts a worker for that) instead of asking me</label>
      <label for="aa">Approve by itself<span class="small muted block">Requests from a worker's CLI that Council answers without asking you. "Read-only" and "routine" judge the command's text and try to leave pushes, deletions, network use and sudo to you. That is a best-effort check, not a sandbox: it can miss things, including secrets a command reads, and it doesn't look inside the scripts, builds or tests a command runs. What the CLI allows or refuses by itself never comes to Council for approval.</span></label>
      <div class="col">
        <select id="aa" bind:value={draft.auto_approve}>
          <option value="reads">Read-only commands (find, ls, grep, cat, git log…)</option>
          <option value="routine">Also routine work (builds, tests, commits, moving files in the repo)</option>
          <option value="all">Everything: approve every request a worker's CLI raises</option>
          <option value="off">Nothing: Council approves none by itself</option>
        </select>
        {#if draft.auto_approve === "all"}<span class="small warn-text">Risky: Council approves every request unchecked, which can include pushing, deleting, using the network, reading secrets and changing files outside the worktree. Requests already waiting are approved when you save. The CLI can still refuse some actions itself. Visual sign-offs, questions and GitHub confirmations (if on) still come to you, and requests you already answered stay as they are.</span>{/if}
      </div>
      <span>Web research</span>
      <label class="check"><input type="checkbox" bind:checked={draft.web_research} /> The coordinator and read-only workers can search the web and read pages (the model's own web search; workers that change files don't get this and use Allowed websites instead)</label>
      <span>Index</span>
      <label class="check"><input type="checkbox" bind:checked={draft.index_auto} /> Index conversations: a one-line summary, category and tags for each question, so you can find it again (a short model call after a conversation turn, shared with the parking lot's)</label>
      <span>Parking lot</span>
      <label class="check"><input type="checkbox" bind:checked={draft.parking_auto} /> Catch side ideas automatically: after a conversation turn, a short model call on the coordinator's account picks out tangents and "later"s for the project's parking lot</label>
      <label for="al">Allowed commands<span class="small muted block">Claude workers that can edit may run commands starting with these without asking. One per line. Entries starting with git push, curl, wget, ssh, scp, nc or sudo are refused, but Council doesn't check what an allowed script or build does.</span></label>
      <textarea id="al" rows="8" class="mono" bind:value={allowText}></textarea>
      <label for="ws">Allowed websites<span class="small muted block">Workers may read these sites without asking (Claude's web fetch, Codex's commands like curl). One per line; a site includes its subdomains. For other sites the CLI may raise a request (answered as set in Approve by itself) or refuse.</span></label>
      <textarea id="ws" rows="5" class="mono" bind:value={sitesText} placeholder={"docs.godotengine.org\ngithub.com\nblender.org"}></textarea>
    </div>
    <DispatchHolds />

        {:else if tab === "rules"}
          <p class="small muted">Rules added to what each role is told, whatever the provider, account or project. Projects add their own on top (Project → Settings).</p>
    <div class="grid">
      <label for="hr">House rules<span class="small muted block">Every worker gets these, whatever the provider, account, project or role (before the project's instructions and its task).</span></label>
      <textarea id="hr" rows="5" bind:value={draft.worker_rules} placeholder="e.g. Write tests for every change. Never commit generated files."></textarea>
      <label for="hrr">Reviewer rules<span class="small muted block">Added for read-only (review) workers.</span></label>
      <textarea id="hrr" rows="3" bind:value={draft.reviewer_rules}></textarea>
      <label for="hrv">Graphical work rules<span class="small muted block">Added for graphical workers.</span></label>
      <textarea id="hrv" rows="3" bind:value={draft.visual_rules}></textarea>
      <label for="crg">Coordinator rules<span class="small muted block">Rules every project's coordinator follows, added to its prompt. Each project can add its own in its settings. Workers don't see these.</span></label>
      <textarea id="crg" rows="5" bind:value={draft.coordinator_rules} placeholder="e.g. Prefer cloud workers for coding. Summarize what every worker did when it finishes."></textarea>
    </div>
        {:else if tab === "tools"}
    <p class="small muted">
      MCP servers every worker gets, on any account and either CLI (projects can switch some off). Claude workers may use their
      tools without asking. Ask and group-chat seats never get tools. Saved in settings.toml, environment values included.
    </p>
    <div class="list">
      {#each draft.mcp_servers as m, i (m.name)}
        <div class="card row tool">
          <input type="checkbox" bind:checked={draft.mcp_servers[i].enabled} aria-label="Enabled" />
          <div class="grow">
            <strong>{m.name}</strong>
            <div class="small muted mono ell">{m.url ?? [m.command, ...m.args].join(" ")}{Object.keys(m.env).length ? ` · env: ${Object.keys(m.env).join(", ")}` : ""}</div>
          </div>
          <button class="ghost danger" onclick={() => (draft!.mcp_servers = draft!.mcp_servers.filter((x) => x.name !== m.name))}>Remove</button>
        </div>
      {:else}
        <p class="small muted">No shared tools yet.</p>
      {/each}
    </div>
    <div class="row wrap">
      <button onclick={importFromCodex}>Import from Codex…</button>
      <input type="text" class="tname" placeholder="name" bind:value={newTool.name} aria-label="Tool name" />
      <input type="text" class="grow mono" placeholder="command and arguments, or http://… URL" bind:value={newTool.where} aria-label="Tool command or URL" />
      <button onclick={addManual} disabled={!newTool.name.trim() || !newTool.where.trim()}>Add</button>
    </div>
    {#if candidates?.length}
      <div class="card cands">
        <div class="small muted">Found in your Codex setup:</div>
        {#each candidates as c (c.name)}
          <div class="row"><strong class="grow">{c.name} <span class="small muted mono">{c.url ?? c.command}</span></strong><button onclick={() => addTool(c)}>Add</button></div>
        {/each}
        <button class="ghost small" onclick={() => candidates!.forEach(addTool)}>Add all</button>
      </div>
    {/if}
    {#if toolErr}<div class="small muted">{toolErr}</div>{/if}

        {:else if tab === "github"}
    <div class="grid">
      <label for="cb">Claude branch pattern</label>
      <input id="cb" type="text" class="mono" bind:value={draft.claude_branch_pattern} />
      <label for="xb">Codex branch pattern</label>
      <input id="xb" type="text" class="mono" bind:value={draft.codex_branch_pattern} />
      <span>GitHub features</span>
      <label class="check"><input type="checkbox" bind:checked={draft.github_enabled} /> Use my signed-in <code>gh</code> for issues, the board, claims and PRs</label>
      <span></span>
      <label class="check"><input type="checkbox" bind:checked={draft.github_confirm_writes} /> Ask me before the coordinator changes anything on GitHub</label>
      <label for="ghp">gh path</label>
      <input id="ghp" type="text" placeholder="Empty = find gh on PATH" bind:value={draft.gh_path} />
    </div>

        {:else if tab === "updates"}
    <div class="grid">
      <span>Version</span>
      <div class="small">
        Council {updates.status?.current ?? ""}
        {#if updates.status?.ready} · <b>{updates.status.ready} installed, starts next launch</b>{:else if updates.status?.available} · <b>{updates.status.available.version} is available</b>{:else if updates.status?.checked_at} · up to date{/if}
        {#if updates.status?.checked_at}<span class="muted"> (checked {new Date(updates.status.checked_at).toLocaleString()})</span>{/if}
      </div>
      <span>Automatic</span>
      <label class="check"><input type="checkbox" bind:checked={draft.auto_update} /> Update automatically. Council checks GitHub when it opens and every 6 hours, and installs signed updates by itself. At launch it restarts into the new version straight away (unless a worker is running); otherwise the new version starts next time.</label>
      <span></span>
      <div class="row small">
        {#if updates.status?.supported}
          <button onclick={() => updates.checkNow()} disabled={updates.busy}>{updates.busy ? "Checking…" : "Check now"}</button>
          {#if updates.status?.ready}<button class="primary" onclick={() => updates.install()} disabled={updates.busy}>Restart now</button>{:else if updates.status?.available}<button class="primary" onclick={() => updates.install()} disabled={updates.busy}>Update and restart</button>{/if}
        {:else}
          <span class="muted">This copy was built from source, so it can't update itself. The installed Council (scripts/install.sh) can.</span>
        {/if}
      </div>
      {#if updates.error || updates.status?.error}<span></span><div class="error-box small">{updates.error ?? updates.status?.error}</div>{/if}
    </div>

          <h3>Privacy</h3>
  <p class="small muted">Council's only network calls of its own are the update check above (switch it off there) and, when you set one up, backups to your private GitHub repo through <code>gh</code>, plus the one-time voice model download. Dictation is transcribed on this computer; audio never leaves it. Council Remote, when you turn it on, only listens on this computer for Tailscale to pass on; it never calls out. No telemetry, analytics or crash reports. Otherwise only the <code>claude</code> and <code>codex</code> programs (and <code>git</code>/<code>gh</code> when GitHub features are on) talk to the internet.</p>
        {/if}
      {/if}
      {#if draft && DRAFT_TABS.includes(tab) && (dirty || saveMsg || saveErr)}
        <div class="savebar" class:dirty>
          {#if saveErr}<span class="small bad-text grow">{saveErr}</span>{:else if dirty}<span class="small grow">Unsaved changes</span>{:else}<span class="small ok-text grow">{saveMsg}</span>{/if}
          {#if dirty}<button class="ghost" onclick={discard}>Discard</button><button class="primary" onclick={save}>Save</button>{/if}
        </div>
      {/if}
    </section>
  </div>
  </div>
</div>

<style>
  .settings { max-width: 1060px; }
  .cq { container-type: inline-size; }
  .layout { display: grid; grid-template-columns: 190px minmax(0, 1fr); gap: 24px; align-items: start; }
  .tabs { display: flex; flex-direction: column; gap: 2px; position: sticky; top: 0; }
  .tab { text-align: left; padding: 7px 10px; border-radius: 6px; display: flex; gap: 8px; align-items: center; }
  .tab.on { background: var(--selected); font-weight: 600; }
  .ic { width: 1.2em; text-align: center; opacity: 0.8; }
  .body { min-width: 0; }
  .title { margin-top: 0; }
  h3 { margin: 24px 0 8px; font-size: 14px; }
  .fonts { display: grid; grid-template-columns: repeat(auto-fill, minmax(200px, 1fr)); gap: 8px; margin-bottom: 12px; }
  .fontcard { display: flex; flex-direction: column; gap: 2px; text-align: left; padding: 10px 12px; border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface); }
  .fontcard.on { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .fname { font-weight: 600; }
  .fsample { font-size: 15px; }
  .fnote { font-family: var(--font); }
  .sizes input[type="range"] { width: 220px; }
  .val { min-width: 4em; font-variant-numeric: tabular-nums; }
  .preview { margin-top: 10px; line-height: 1.62; max-width: 60ch; }
  .savebar { position: sticky; bottom: 0; margin-top: 20px; display: flex; gap: 8px; align-items: center; padding: 10px 12px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); box-shadow: 0 -2px 10px rgb(0 0 0 / 0.08); }
  .savebar.dirty { border-color: var(--accent); }
  .bad-text { color: var(--bad); }
  @container (max-width: 760px) {
    .layout { grid-template-columns: minmax(0, 1fr); gap: 12px; }
    .tabs { flex-direction: row; overflow-x: auto; position: static; padding-bottom: 4px; }
    .tab { white-space: nowrap; }
    .grid { grid-template-columns: minmax(0, 1fr) !important; }
  }

  .list { display: flex; flex-direction: column; gap: 6px; margin-bottom: 8px; }
  .add { padding: 10px; }
  .wrap { flex-wrap: wrap; }
  .kind { width: auto; }
  .grid { display: grid; grid-template-columns: 210px 1fr; gap: 10px 16px; align-items: start; }
  .grid > label, .grid > span { padding-top: 6px; }
  .block { display: block; }
  .narrow { max-width: 200px; }
  .seg { display: inline-flex; border: 1px solid var(--border); border-radius: 7px; overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: transparent; }
  .seg button + button { border-left: 1px solid var(--border); }
  .seg button.on { background: var(--selected); color: var(--text); font-weight: 600; }
  .hint { margin: 6px 0 0; }
  .themes { margin: 8px 0 4px; }
  .theme-tools { gap: 12px; margin-bottom: 4px; }
  .themes h4 .count { font-weight: 400; margin-left: 4px; }
  .themes h4 { margin: 14px 0 6px; font-weight: 600; text-transform: uppercase; letter-spacing: 0.04em; font-size: 11px; }
  .swatches { display: grid; grid-template-columns: repeat(auto-fill, minmax(124px, 1fr)); gap: 10px; }
  .swatch { display: flex; flex-direction: column; gap: 6px; padding: 6px; text-align: left; border-radius: 10px; }
  .swatch.on { border-color: var(--accent); box-shadow: 0 0 0 1px var(--accent); }
  .mini { display: flex; height: 64px; border-radius: 6px; overflow: hidden; background: var(--s-bg); border: 1px solid var(--s-border); }
  .mini-side { width: 22%; background: var(--s-sidebar); border-right: 1px solid var(--s-border); display: flex; flex-direction: column; gap: 4px; padding: 6px 4px; }
  .mini-side i { display: block; height: 3px; border-radius: 2px; background: var(--s-muted); opacity: 0.6; }
  .mini-side i:first-child { background: var(--s-accent); opacity: 1; }
  .mini-main { flex: 1; display: flex; flex-direction: column; gap: 5px; padding: 6px; min-width: 0; }
  .mini-card { display: flex; flex-direction: column; gap: 3px; background: var(--s-surface); border: 1px solid var(--s-border); border-radius: 4px; padding: 3px 5px; }
  .mini-card b { color: var(--s-text); font-size: 11px; line-height: 1.1; }
  .mini-line { height: 3px; border-radius: 2px; background: var(--s-muted); width: 80%; }
  .mini-line.short { width: 50%; }
  .mini-row { display: flex; align-items: center; gap: 4px; }
  .mini-btn { width: 26px; height: 8px; border-radius: 3px; background: var(--s-accent); }
  .mini-dot { width: 6px; height: 6px; border-radius: 50%; }
  .mini-dot.ok { background: var(--s-ok); }
  .mini-dot.bad { background: var(--s-bad); }
  .swatch-name { display: flex; align-items: center; gap: 6px; font-size: 12.5px; }
  .badge { margin-left: auto; font-size: 10.5px; padding: 0 6px; border-radius: 8px; background: var(--accent); color: var(--accent-text); }
  .check { display: flex; gap: 8px; align-items: center; padding-top: 6px; }
  .tool { padding: 8px 12px; }
  .ell { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .tname { width: 140px; }
  .cands { display: flex; flex-direction: column; gap: 6px; margin-top: 8px; padding: 10px; }
  .ok-text { color: var(--ok); }
  .error-box { margin-top: 8px; }
  .warn-text { color: var(--bad); }
  .col { display: flex; flex-direction: column; gap: 4px; }
</style>
