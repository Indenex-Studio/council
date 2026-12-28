<script module lang="ts">
  import type { Typography as Type } from "../lib/ui131/preferences";
  /** What is being edited and not saved yet. A parent can hold it while this editor is closed. */
  export interface AppearanceEdits { project: string; pending: Partial<Type>; reset: boolean; zoom?: number }
</script>
<script lang="ts">
  import { onMount, tick } from "svelte";
  import { isRemote, type Settings } from "../lib/api.svelte";
  import { app, appearance, appearancePort, previewAppearance } from "../lib/state.svelte";
  import { projects } from "../lib/projects.svelte";
  import { FONTS } from "../lib/fonts";
  import { ACCENTS, THEMES, accented, resolveTheme, type Accent, type Theme } from "../lib/themes";
  import { BOUNDS, resetTypography, resolvePreferences, setPreferences, type GlobalPatch, type ProjectPatch, type Scope } from "../lib/ui131/preferences";

  const own = $state<AppearanceEdits>({ project: "", pending: {}, reset: false });
  let { edits = $bindable(own) }: { edits?: AppearanceEdits } = $props();
  const project = $derived(edits.project);
  let scope = $derived<Scope>(project ? { project } : "global");
  const dirty = $derived(edits.reset || !!Object.keys(edits.pending).length || edits.zoom !== undefined);
  let root = $state<HTMLElement>();
  let busy = $state(false);
  let error = $state("");
  let status = $state("");
  let all = $state(false);
  let dark = $state(false);
  const sliders = [
    ["text_size", "Text size", 1, " px"], ["weight", "Weight", 1, ""],
    ["line_height", "Line height", 100, ""], ["letter_spacing", "Letter spacing", 1000, " em"],
    ["word_spacing", "Word spacing", 1000, " em"],
  ] as const;
  const accents = Object.keys(ACCENTS) as Accent[];
  const canSave = !!appearancePort.patch;

  onMount(() => {
    const os = matchMedia("(prefers-color-scheme: dark)");
    const update = () => { dark = os.matches; };
    update();
    os.addEventListener("change", update);
    return () => {
      os.removeEventListener("change", update);
      previewAppearance(null);
    };
  });

  function edit(settings: Settings, e: AppearanceEdits = edits) {
    const to: Scope = e.project ? { project: e.project } : "global";
    const base = e.reset ? resetTypography(settings, to) : settings;
    const next = setPreferences(base, to, e.pending);
    return e.zoom === undefined ? next : setPreferences(next, "global", { ui_zoom: e.zoom });
  }
  const draft = $derived.by(() => {
    if (!app.settings || !dirty) return app.settings;
    try { return edit(app.settings); } catch { return null; }
  });
  const look = $derived(resolvePreferences(draft, project));
  const shown = $derived(resolveTheme(look.theme, dark));
  const follow = $derived(look.theme.theme === "system");
  const locked = $derived(look.state === "unsupported" || look.state === "newer");
  const t = $derived(look.typography);
  const expanded = $derived(all || follow || THEMES.slice(2).includes(shown));
  $effect(() => {
    previewAppearance(draft, project);
  });

  function discard() {
    edits.pending = {};
    edits.reset = false;
    edits.zoom = undefined;
    error = status = "";
  }

  /** Drops what was saved. This editor may have been closed and opened again meanwhile, and something else changed in it. */
  function settle(sent: AppearanceEdits) {
    edits.pending = Object.fromEntries(Object.entries(edits.pending).filter(([k, v]) => v !== sent.pending[k as keyof Type]));
    if (sent.reset) edits.reset = false;
    if (edits.zoom === sent.zoom) edits.zoom = undefined;
  }

  async function persist(patch?: GlobalPatch | ProjectPatch) {
    if (busy || !draft) return;
    const control = document.activeElement;
    const sent = $state.snapshot(edits) as AppearanceEdits;
    busy = true;
    error = status = "";
    // Controls stay disabled while the store rebases these edits on freshly read settings.
    const result = patch ? await appearance.set(scope, patch) : await appearance.save(s => edit(s, sent));
    if (!result.ok) error = result.message;
    else {
      app.settings = result.settings;
      if (!patch) settle(sent);
      status = patch ? "Colors saved." : "Changes saved.";
    }
    busy = false;
    // Disabling a focused control drops the focus to the page. Take it back unless it went somewhere else.
    await tick();
    if (!(control instanceof HTMLElement) || !root?.contains(document.activeElement) && document.activeElement !== document.body) return;
    if (control.isConnected && root?.contains(control)) control.focus({ preventScroll: true });
    // "Save changes" is gone once everything is saved.
    else if (root?.isConnected && control !== document.body && !control.isConnected) root.focus({ preventScroll: true });
  }

  function selected(theme: Theme) {
    return !follow ? theme === shown :
      resolveTheme({ ...look.theme, theme: theme.dark ? "dark" : "light" }) === theme;
  }
  function choose(theme: Theme) {
    void persist(!follow ? { theme: theme.id } : theme.dark ? { theme_dark: theme.id } : { theme_light: theme.id });
  }
</script>

<section class="appearance" aria-label="Appearance settings" tabindex="-1" bind:this={root}>
  {#if !draft}
    <p role="alert">Appearance settings are unavailable. Reopen Appearance after settings load.</p>
  {:else}
    <div class="line heading">
      <h1>Appearance</h1>
      <label class="line">Apply to
        <select bind:value={edits.project} disabled={busy || dirty || locked} onchange={() => { status = error = ""; all = false; }}>
          <option value="">All projects</option>
          {#each projects.list as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
        </select>
      </label>
    </div>
    {#if dirty}<p class="muted small">Save or discard changes before switching projects.</p>{/if}
    {#if locked}<p role="alert">Update Council to edit spacing, accents and project overrides.</p>{/if}
    {#if !canSave}<p role="status">This version of Council can't save appearance changes safely yet. You can preview typography and zoom here.</p>{/if}
    {#if look.issues.length}<p role="status">Some saved values are invalid. Council is showing safe values.</p>{/if}
    <fieldset disabled={busy}>
      <div class="columns">
        <div>
          <div class="line">
            <h2>Theme</h2>
            <select aria-label="Theme mode" value={follow ? "system" : "fixed"}
              onchange={(e) => persist({ theme: e.currentTarget.value === "system" ? "system" : shown.id })}>
              <option value="fixed">One theme</option><option value="system">Follow system</option>
            </select>
          </div>
          {#if follow}<p class="muted small">Choose one light and one dark theme.</p>{/if}
          <div class="cards">
            {#each expanded ? THEMES : THEMES.slice(0, 2) as theme (theme.id)}
              {@const k = accented(theme, look.accent).tokens}
              <button class="sample" aria-pressed={selected(theme)} onclick={() => choose(theme)}>
                <span class="mini" aria-hidden="true" style:background={k.bg} style:--ink={k.accent} style:--line={k.muted}>
                  <span style:background={k.sidebar}><i></i><i></i><i></i></span>
                  <span><i></i><i></i><i></i></span>
                </span>
                <span class="name">{theme.name} {#if selected(theme)}<span aria-hidden="true">✓</span>{/if}</span>
              </button>
            {/each}
          </div>
          {#if !expanded}<button class="link" onclick={() => all = true}>Browse all themes ›</button>{/if}
          {#if project}
            <button class="link" onclick={() => persist({ theme: null, theme_dark: null, theme_light: null, accent: null })}>Use global colors</button>
          {/if}
          <hr />
          <div class="line">
            <h2>Accent</h2>
            <span class="muted small">{look.accent === "default" && shown.id === "linen-cream" ? "Plum" : look.accent === "default" && shown.id === "driftwood" ? "Peach" : ACCENTS[look.accent][0]}</span>
          </div>
          <div class="colors">
            {#each accents as id}
              {@const k = accented(shown, id).tokens}
              <button class="swatch" disabled={locked} aria-label={ACCENTS[id][0]} title={ACCENTS[id][0]} aria-pressed={look.accent === id}
                onclick={() => persist({ accent: id })}>
                <span style:background={k.accent} style:color={k["accent-text"]}>{look.accent === id ? "✓" : ""}</span>
              </button>
            {/each}
          </div>
          <hr />
          <div class="line">
            <h2>Typography</h2>
            <button class="link" disabled={locked} onclick={() => { edits.pending = {}; edits.reset = true; status = ""; }}>
              {project ? "Use global type" : "↺ Reset type"}
            </button>
          </div>
          <select class="font" aria-label="Reading font" value={t.font} onchange={(e) => { edits.pending.font = e.currentTarget.value; status = ""; }}>
            {#each FONTS as f}<option value={f.id}>{f.label}</option>{/each}
          </select>
          {#each sliders as [key, label, divisor, suffix]}
            <label class="slider">
              {label}
              <input type="range" min={BOUNDS[key].min} max={BOUNDS[key].max} value={t[key]}
                disabled={locked && key !== "text_size"} aria-label={label} aria-valuetext={t[key] / divisor + suffix}
                oninput={(e) => { edits.pending[key] = e.currentTarget.valueAsNumber; status = ""; }} />
              <span>{t[key] / divisor}{suffix}</span>
            </label>
          {/each}
          <p class="small muted">{project ? "Use global type clears only this project’s typography." : "Reset type restores Lexend Open. Colors and zoom stay the same."}</p>
        </div>
        <div>
          <div class="line"><h2>Preview</h2><span class="small muted">Reading and code</span></div>
          <div class="preview">
            <div class="bar">Conversation</div>
            <div class="example">
              <p class="question">How will messages look?</p>
              <strong>Coordinator</strong>
              <p>Adjust the spacing and weight to make longer replies easier to read. Code keeps its own font.</p>
              <code>grid-template-columns: 1fr auto;</code>
            </div>
          </div>
          {#if canSave}<p class="muted">Theme and accent changes save immediately.</p>{/if}
          {#if !isRemote}
            <hr />
            <label class="slider">Interface zoom
              <input type="range" aria-label="Interface zoom" min="70" max="175" step="5" value={look.ui_zoom}
                oninput={(e) => { edits.zoom = e.currentTarget.valueAsNumber; status = ""; }} />
              <span>{look.ui_zoom}%</span>
            </label>
            <button class="link" disabled={look.ui_zoom === 100} onclick={() => edits.zoom = 100}>Reset zoom for all projects</button>
          {/if}
        </div>
      </div>
    </fieldset>
    <footer class="line" class:shown={!!error || busy || !!status || dirty}>
      {#if error}<span class="error-box" role="alert">{error}</span>{:else}<span role="status">{busy ? "Saving…" : status || (dirty ? "Unsaved changes" : "")}</span>{/if}
      {#if dirty}
        <div class="line">
          <button disabled={busy} onclick={discard}>Discard</button>
          <button class="primary" disabled={busy} onclick={() => persist()}>Save changes</button>
        </div>
      {/if}
    </footer>
  {/if}
</section>
<style>
  .appearance { container-type: inline-size; max-width: 1020px; margin: auto; overflow-wrap: anywhere; }
  fieldset { min-width: 0; margin: 0; border: 0; padding: 0; }
  .line { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 10px; min-height: 40px; }
  .heading { margin-bottom: 18px; }
  h1, h2 { margin: 0; font-weight: 650; }
  h1 { font-size: 26px; }
  h2 { font-size: 17px; }
  select, button { width: auto; max-width: 100%; min-height: 40px; border-color: var(--muted); border-radius: 9px; }
  label { min-width: 0; max-width: 100%; }
  select { max-width: min(240px, 100%); }
  .columns { display: grid; grid-template-columns: minmax(0, 1.12fr) minmax(0, 1fr); gap: 5%; }
  .cards { display: grid; grid-template-columns: repeat(2, minmax(0, 1fr)); gap: 14px; margin: 12px 0 4px; }
  .sample { padding: 0; text-align: left; overflow: hidden; background: var(--bg); }
  .sample[aria-pressed=true] { box-shadow: 0 0 0 2px var(--accent); border-color: var(--bg); color: var(--accent); }
  .sample:focus-visible, .swatch:focus-visible { outline-offset: 4px; outline-width: 3px; }
  .name { display: flex; justify-content: space-between; font-weight: 600; padding: 10px 8px; font-size: 13px; }
  .mini { display: grid; grid-template-columns: 25% auto; border-bottom: 1px solid var(--border); }
  .mini span { padding: 14px 8px; }
  i { display: block; height: 5px; background: var(--line); opacity: 0.5; border-radius: 5px; }
  i + i { margin-top: 8px; }
  i:first-child { background: var(--ink); opacity: 1; width: 52%; }
  i:last-child { width: 76%; }
  .link { background: transparent; border-color: transparent; color: var(--accent); font-weight: 600; padding: 4px 2px; font-size: 13px; }
  hr { border: 0; border-top: 1px solid var(--border); margin: 16px 0; }
  .colors { display: flex; flex-wrap: wrap; gap: 4px; margin-top: 6px; }
  .swatch { padding: 5px; border: none; background: transparent; border-radius: 50%; }
  .swatch span { display: grid; place-content: center; width: 30px; height: 30px; border-radius: 50%; }
  .swatch[aria-pressed=true] span { outline: 2px solid var(--accent); outline-offset: 2px; }
  .font { width: 100%; max-width: none; margin: 10px 0; }
  .slider { display: grid; grid-template-columns: 110px 1fr 74px; align-items: center; gap: 10px; }
  .slider span { text-align: right; color: var(--accent); font-variant-numeric: tabular-nums; }
  input { accent-color: var(--accent); min-width: 0; margin: 0; width: 100%; height: 42px; }
  .preview { background: var(--surface); border: 1px solid var(--border); border-radius: 16px; overflow: hidden; margin-top: 12px; }
  .bar { background: var(--sidebar); padding: 15px 20px; font-weight: 600; }
  .example { padding: 22px; font-size: var(--text-size); font-weight: var(--text-weight); line-height: var(--text-leading); letter-spacing: var(--letter-spacing); word-spacing: var(--word-spacing); }
  .question { background: var(--selected); padding: 12px 16px; border-radius: 14px 14px 3px 14px; margin: 0 0 20px 12%; }
  strong { color: var(--accent); font-size: 14px; }
  code { display: block; padding: 12px; font-size: 14px; font-weight: 450; }
  .appearance:focus { outline: none; }
  /* In a low window the footer would cover the row being changed. */
  @media (min-height: 700px) {
    /* As far down as the padding of .page, so that nothing shows below it. */
    footer.shown { position: sticky; bottom: -60px; }
    fieldset :is(button, select, input) { scroll-margin-bottom: 80px; }
  }
  footer.shown { background: var(--bg); padding: 12px 0; border-top: 1px solid var(--border); }
  footer span { flex: 1 1 180px; }
  footer .line { margin-left: auto; }
  @container (max-width: 680px) {
    .columns { display: block; }
    .example { padding: 15px; }
    .slider { grid-template-columns: 102px 1fr 66px; font-size: 13px; gap: 5px; }
  }
  @container (max-width: 270px) {
    .cards { grid-template-columns: 1fr; }
    .slider { grid-template-columns: auto auto; }
    input { grid-row: 2; grid-column: 1 / -1; }
  }
</style>
