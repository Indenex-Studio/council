<script lang="ts">
  import { raiseQuestion } from "../../ask";
  import { untrack } from "svelte";
  import { app } from "../../state.svelte";
  import { projects } from "../../projects.svelte";
  import { previewUrl, type Project, type Visual } from "../../api.svelte";
  import { format, key, kind, paired, revision, short, title, type Revision } from "./media";
  import Workbench from "./Workbench.svelte";
  import Icon from "./Icon.svelte";

  let { project, initial, list, close, refresh, add }: {
    project: Project; initial: Revision; list: Visual[] | null;
    close: () => void; refresh: () => void; add: () => void;
  } = $props();
  let current = $state.raw(untrack(() => initial));
  let reference = $state.raw<Revision | null>(untrack(() => initial.commit ? null : paired(list?.find(v => v.id === initial.visual_id), list)));
  let dialog = $state<HTMLDialogElement>();
  let drawer = $state(false);
  let filter = $state("");
  let thread = $state("");
  let workbench = $state<Workbench>();
  let epoch = $state(0);
  // Only frames already decoded by the visible players. Retain at most the two on stage.
  let posters = $state<Record<string, string>>({});
  function poster(id: string, url: string) {
    if (id === current.visual_id || id === reference?.visual_id) posters[id] = url;
  }
  const threads = $derived((projects.threads[project.id] ?? []).filter(t => t.project_id === project.id));
  const visible = $derived((list ?? []).filter(v => v.project_id === project.id));
  const filtered = $derived(visible.filter(v => (!filter || v.kind === filter) && (!thread || v.thread_id === thread)));

  // A full-size viewer like the gallery lightbox. The shell keeps its own navigation and
  // Ctrl+K switcher. The modal traps focus only while the studio is in front.
  $effect(() => {
    const el = dialog;
    if (!el || app.switcherOpen) return;
    el.showModal();
    return () => el.close();
  });

  $effect(() => {
    if (!drawer) return;
    const wide = matchMedia("(min-width: 951px)");
    const dismiss = () => { if (wide.matches) drawer = false; };
    wide.addEventListener("change", dismiss);
    dialog?.querySelector<HTMLButtonElement>(".drawer h2 button")?.focus();
    return () => wide.removeEventListener("change", dismiss);
  });

  async function select(next: Revision, a: Revision | null = null) {
    if (next.project_id !== project.id) return;
    const may = mayLeave();
    if (may !== true && !await may) return;
    drawer = false;
    reference = a;
    posters = {};
    current = next;
    dialog?.querySelector(".studio")?.scrollTo?.(0, 0);
    epoch++;
  }

  // Answers at once when there is nothing to ask.
  function mayLeave() { return !workbench?.hasEditor() || workbench.discardNote(); }
  // The quick switcher replaces the whole view, so it asks the same question first.
  $effect(() => {
    app.mayLeave = mayLeave;
    return () => { if (app.mayLeave === mayLeave) app.mayLeave = null; };
  });
  async function leave(then = close) {
    const may = mayLeave();
    if (may === true || await may) then();
  }
  let returnTo: Element | null = null;
  function escape(event: Event) {
    event.preventDefault();
    returnTo = document.activeElement;
    if (drawer) drawer = false;
    else if (!workbench?.escape()) leave();
  }
  // Browsers stop honouring preventDefault() after repeated Escape presses and close the dialog
  // themselves. Leaving unmounts it and Ctrl+K hides it on purpose. Undo any other close, or an
  // unfinished note would be out of reach and no other preview could open.
  function closed() {
    if (!dialog || dialog.open || app.switcherOpen) return;
    dialog.showModal();
    if (raiseQuestion()) { /* it has the focus */ }
    else if (returnTo instanceof HTMLElement && dialog.contains(returnTo)) returnTo.focus();
    returnTo = null;
  }
</script>

<dialog bind:this={dialog} aria-label="Visual Studio" data-yields-to-switcher oncancel={escape} onclose={closed}>
  <header inert={drawer}>
    <button class="ghost back" onclick={() => leave()}><Icon name="menu" size={19}/> Visuals</button>
    <div class="path"><span>{project.name}</span><span aria-hidden="true">›</span><strong>Visual Studio</strong></div>
    <button class="ghost exit" aria-label="Close Visual Studio" onclick={() => leave()}><kbd>Esc</kbd><Icon name="close" size={23}/></button>
  </header>
  <div class="studio">
    {#if drawer}
      <button class="scrim" aria-label="Dismiss media list" onclick={() => drawer = false}></button>
    {/if}
    <aside class:drawer aria-label="Project media">
      <h2>Project media <button class="ghost" aria-label="Close media list" onclick={() => drawer = false}><Icon name="close"/></button></h2>
      <div class="filters">
        <select aria-label="Filter media by kind" bind:value={filter}>
          <option value="">All kinds</option><option value="concept">Concept</option><option value="progress">Progress</option><option value="final">Final</option>
        </select>
        <select aria-label="Filter media by thread" bind:value={thread}>
          <option value="">All threads</option>
          {#each threads as t (t.id)}<option value={t.id}>T{t.number} · {t.title}</option>{/each}
        </select>
      </div>
      <div class="records">
        {#each filtered as v (v.id)}
          {@const b = current.visual_id === v.id}
          {@const a = reference?.visual_id === v.id}
          <button class="record" class:b class:a aria-pressed={b}
            title={title(v) + " · " + v.id} onclick={() => select(revision(v), paired(v, list))}>
            <span class="thumb">
              {#if kind(v) === "image"}
                <img src={previewUrl(v.id)} alt="" loading="lazy" onerror={e => e.currentTarget.setAttribute("hidden", "")} />
              {:else if kind(v) === "video"}
                {#if (a || b) && posters[v.id]}<img src={posters[v.id]} alt="" />{/if}
                <span class="play"><svg viewBox="0 0 16 16" fill="currentColor" width="14" height="14" aria-hidden="true"><path d="M4 2L14 8 4 14Z"/></svg></span>
              {:else if kind(v) === "model"}3D
              {:else}?{/if}
              {#if reference && (a || b)}<b>{b ? "B" : "A"}</b>{/if}
            </span>
            <span class="caption"><strong>{title(v)}</strong><small>{v.kind} · {format(v)}</small><code>{short(v.id)}</code></span>
          </button>
        {:else}
          <p class="small muted">{list ? "No matching media." : "Media list unavailable."}</p>
        {/each}
      </div>
      <button class="add" onclick={() => leave(add)}><Icon name="plus"/> Add media</button>
    </aside>
    {#key key(current) + epoch}
      <Workbench bind:this={workbench} ref={current} bind:reference {project} {list} {select} {refresh} {poster}
        blocked={drawer || app.switcherOpen} openMedia={() => drawer = true} />
    {/key}
  </div>
</dialog>

<style>
  dialog { position: fixed; inset: 0; width: 100%; height: 100%; max-width: none; max-height: none; padding: 0; margin: 0; border: 0; color: var(--text); background: var(--bg); overflow: hidden; }
  dialog[open] { display: flex; flex-direction: column; }
  header, .path, .back, .exit, .add, h2 { display: flex; align-items: center; gap: 12px; }
  header { padding: max(env(safe-area-inset-top), 14px) 22px 14px; border-bottom: 1px solid var(--border); flex: none; }
  header button, .add { color: var(--accent); font-weight: 600; font-size: .94rem; }
  .back { width: 206px; text-align: left; }
  .path { border-left: 1px solid var(--border); padding-left: 32px; font-size: .95rem; min-width: 0; }
  .path span, .caption strong { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .path span { color: var(--muted); }
  .path strong { white-space: nowrap; }
  .exit { margin-left: auto; color: var(--text); }
  kbd { color: var(--muted); border: 1px solid var(--border); background: var(--surface); border-radius: 5px; padding: 1px 6px; font-size: .8rem; }
  .studio { display: grid; grid-template-columns: 240px minmax(0,1fr) 288px; flex: 1; min-height: 0; }
  aside { display: flex; flex-direction: column; background: var(--sidebar); border-right: 1px solid var(--border); padding: 25px 12px; min-height: 0; }
  h2 { margin: 0 10px; font-size: 1.15rem; justify-content: space-between; }
  h2 button, .scrim { display: none; }
  .filters { display: flex; gap: 4px; margin: 9px 0 16px; }
  .filters select { min-width: 0; width: auto; flex: 1; padding: 5px 3px; color: var(--muted); background: var(--sidebar); border-color: transparent; font-size: .82rem; }
  .records { flex: 1; min-height: 0; overflow: auto; padding: 3px; }
  .record { display: flex; gap: 10px; align-items: center; width: 100%; padding: 10px 8px; background: transparent; border-color: transparent; text-align: left; border-radius: 11px; margin-bottom: 7px; }
  .record.a { background: var(--surface); border-color: var(--border); }
  .record.b { background: var(--bg); border-color: var(--accent); }
  .caption { min-width: 0; font-size: .88rem; line-height: 1.45; }
  .caption strong, .caption small { display: block; }
  .caption small { color: var(--muted); text-transform: capitalize; margin: 1px 0; }
  code { padding: 0; background: transparent; color: var(--muted); font-size: .72rem; }
  .thumb { width: 62px; height: 51px; border-radius: 6px; background: var(--selected); color: var(--accent); display: grid; place-items: center; flex: none; position: relative; }
  .thumb img { width: 100%; height: 100%; object-fit: cover; position: absolute; border-radius: inherit; }
  .play { display: grid; place-items: center; border-radius: 50%; width: 22px; height: 22px; background: #241f20ce; color: white; }
  .thumb img + .play { position: absolute; left: 4px; bottom: 4px; width: 18px; height: 18px; }
  .thumb b { position: absolute; top: -5px; left: -4px; border-radius: 5px; font-size: .78rem; color: var(--accent-text); background: var(--accent); width: 21px; text-align: center; }
  .a .thumb b { background: var(--text); color: var(--bg); }
  .add { margin: 14px 8px 0; justify-content: center; padding: 9px; }
  @media (max-width: 950px) {
    .studio { display: block; overflow-y: auto; overflow-anchor: none; padding-bottom: env(safe-area-inset-bottom); }
    aside, kbd { display: none; }
    aside.drawer { display: flex; position: absolute; inset: 0 auto 0 0; width: min(280px,88vw); z-index: 6; }
    .scrim { display: block; position: absolute; inset: 0; z-index: 5; background: #0006; }
    h2 button { display: flex; }
    header { padding: max(env(safe-area-inset-top), 9px) 10px 9px; gap: 5px; }
    .path { padding-left: 9px; gap: 6px; font-size: .84rem; }
    .back, .exit { padding: 5px; width: auto; font-size: .82rem; gap: 6px; }
  }
  @media (max-width: 420px) {
    .back :global(svg) { display: none; }
    .path { padding-left: 6px; font-size: .8rem; }
  }
</style>
