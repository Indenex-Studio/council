<script lang="ts">
  import { ask } from "../../ask";
  import { onDestroy, tick, untrack } from "svelte";
  import type { Project, Visual } from "../../api.svelte";
  import { visualUrl } from "../../api.svelte";
  import { app } from "../../state.svelte";
  import { projects } from "../../projects.svelte";
  import ModelViewer from "../../ModelViewer.svelte";
  import { markedPicture, sendNotes, visualName } from "../../pictureNotes";
  import { contain, zoomBox } from "../../zoom";
  import { Zoomer } from "../../zoomer.svelte";
  import ZoomControls from "../../ZoomControls.svelte";
  import Icon from "./Icon.svelte";
  import Picture from "./Picture.svelte";
  import Transport from "./Transport.svelte";
  import Notes from "./Notes.svelte";
  import { annotations, type Draft, type DraftView, type Note, type Shape, type Size } from "./annotations";
  import { canSeek, comparable, format, key, kind, label, revision, short, signoffs, status, title, type Revision } from "./media";

  let { project, list, ref, reference = $bindable(), blocked, openMedia, select, refresh, poster }: {
    project: Project; list: Visual[] | null; ref: Revision; reference: Revision | null; blocked: boolean;
    openMedia: () => void; select: (next: Revision, a?: Revision | null) => void; refresh: () => void; poster: (id: string, url: string) => void;
  } = $props();

  const mediaStatus = $derived(status(ref, list, projects.openDecisions));
  const record = (r: Revision) => list?.find(v => v.project_id === project.id && v.id === r.visual_id);
  const item = $derived(record(ref));
  const b = $derived(mediaStatus === "current" ? item : undefined);
  const a = $derived(reference && status(reference, list, projects.openDecisions) === "current" ? record(reference) : undefined);
  const options = $derived((list ?? []).filter(v => b && comparable(v, b)));
  const thread = $derived((projects.threads[project.id] ?? []).find(t => t.id === b?.thread_id && t.project_id === project.id));
  const commits = $derived(b ? signoffs(projects.openDecisions, b) : []);
  const video = $derived(b && kind(b) === "video");
  const model = $derived(b && kind(b) === "model");
  const messages = {
    missing: "This media is missing. Notes stay with the original upload.",
    stale: "This revision has changed or its sign-off is no longer open.",
    unsupported: "This media format is unsupported.",
    unknown: "The media list is unavailable. Reconnect or retry.",
    current: "",
  };
  let size = $state.raw<Size>();
  let player = $state.raw<HTMLVideoElement>();
  let other = $state.raw<HTMLVideoElement>();
  let error = $state("");
  let compareError = $state("");
  let message = $state("");
  let comparing = $state(untrack(() => !!reference));
  let compared = $state(false);
  let flipped = $state(false);
  let split = $state(42);
  let expanded = $state(false);
  let time = $state(0);
  let still = $state("");
  function thumbnail(v: HTMLVideoElement) {
    if (v.readyState < 2 || v.seeking) return "";
    try {
      const canvas = document.createElement("canvas");
      canvas.width = 160;
      canvas.height = 90;
      canvas.getContext("2d")!.drawImage(v, 0, 0, 160, 90);
      return canvas.toDataURL("image/jpeg", .8);
    } catch { return ""; }
  }
  function snapshot() {
    if (player?.paused && !player.seeking) {
      still = thumbnail(player);
      poster(ref.visual_id, still);
    }
  }
  $effect(() => {
    if (!b) {
      pause();
      player = other = undefined;
      size = undefined;
      frame = null;
      selected = null;
      compared = false;
    } else if (!a && reference) {
      pause();
      compared = false;
      other = undefined;
    }
  });
  let frame = $state<number | null>(null);
  let muted = $state(true);
  let playing = $state(false);
  let seeking = $state(false);
  let ended = false;
  let stage = $state<HTMLDivElement>();
  let placement = $state<HTMLButtonElement>();
  let picker = $state<HTMLSelectElement>();
  let textField = $state<HTMLTextAreaElement>();
  let width = $state(0);
  let height = $state(0);
  let onScreen = $state(true);
  const zoom = new Zoomer({ natural: () => size, shown: box => contain(size, box), enabled: () => !model && !failure && !!size });
  $effect(() => { void width; void height; untrack(() => zoom.pan(0, 0)); });
  const failure = $derived(messages[mediaStatus] || error);
  const pair = $derived(!!a && !!b && comparable(a, b) && !compareError && !failure);
  // Infinity for streamed files until they have played through. They can play before then, but
  // seeking, comparing and frame notes all need the real length.
  let length = $state(0);
  let otherLength = $state(0);
  const duration = $derived(Math.min(player ? length : 0, pair && other ? otherLength : Infinity));
  const timed = $derived(!video || Number.isFinite(duration));
  const usable = $derived(!failure && !!size && (!video || !!player) && (!reference || (pair && compared)));

  // Never silently substitute the other side if a revision disappears.
  function choose(id: string) {
    pause();
    const choice = options.find(v => v.id === id);
    if (choice && reference?.visual_id === id && !compareError) return;
    compared = false;
    other = undefined;
    compareError = "";
    reference = choice ? revision(choice) : null;
  }

  function mode(compare: boolean) {
    comparing = compare;
    choose("");
    if (compare) void tick().then(() => picker?.focus());
  }

  function pause() {
    player?.pause();
    other?.pause();
    playing = false;
  }
  onDestroy(() => { ended = true; pause(); });

  $effect(() => {
    if (blocked || !onScreen || !usable) untrack(pause);
  });
  $effect(() => {
    if (!stage || !globalThis.IntersectionObserver) return;
    const observer = new IntersectionObserver(([entry]) => { onScreen = entry.isIntersecting; });
    observer.observe(stage);
    return () => observer.disconnect();
  });

  function sync() {
    if (!player) return;
    time = Math.min(player.currentTime, duration);
    seeking = player.seeking;
    if (pair && other && !other.seeking && Math.abs(other.currentTime - time) > (playing ? .1 : .001))
      other.currentTime = time;
    if (time >= duration) pause();
  }

  function seek(at: number) {
    if (!player || !usable || !timed || editing) return;
    still = "";
    pause();
    selected = null;
    frame = null;
    time = Math.min(duration, Math.max(0, at));
    player.currentTime = time;
    seeking = player.seeking;
    if (other) other.currentTime = time;
  }

  async function play() {
    if (!player || editing || !usable || document.hidden || blocked || !onScreen) return;
    if (playing) return pause();
    message = "";
    selected = null;
    if (time >= duration) seek(0);
    playing = true;
    try {
      await Promise.all([player.play(), other?.play()]);
    } catch {
      if (!ended && playing) { pause(); message = "Playback failed. Try opening this video on its own."; }
    }
  }

  function measure(seconds: number) {
    length = seconds;
    if (Number.isFinite(seconds) || !comparing) return;
    mode(false);
    message = "Play this video to the end once before comparing it. Its length is not known yet.";
  }

  function measureReference(seconds: number) {
    otherLength = seconds;
    if (Number.isFinite(seconds)) return;
    pause();
    compared = false;
    other = undefined;
    compareError = "The length of this video is not known, so it can't be the reference.";
  }

  function ready(dimensions: Size, element?: HTMLVideoElement) {
    player = element;
    size = dimensions;
    if (element) {
      measure(element.duration);
      if (!Number.isFinite(element.duration)) time = 0;
      still = thumbnail(element);
      poster(ref.visual_id, still);
    }
    if (element && time) element.currentTime = Math.min(time, element.duration);
  }

  function compareReady(_: Size, v?: HTMLVideoElement) {
    if (v) {
      measureReference(v.duration);
      if (compareError) return;
    }
    other = v;
    compared = true;
    if (current) reveal(current.shape);
    if (v) {
      if (a) poster(a.id, thumbnail(v));
      if (time >= v.duration) seek(0);
      else v.currentTime = time;
    }
  }

  let draft = $state.raw<Draft>();
  let view = $state.raw<DraftView>();
  let draftError = $state("");
  let selected = $state<string | null>(null);
  let editing = $state<{ id?: string; time: number | null; shape: Shape; text: string } | null>(null);
  const current = $derived(view?.notes.find(n => n.id === selected));
  const outdated = $derived(view && (view.stale || annotations?.mediaState(view.target, list,
    { commit: ref.commit, size, loadFailed: !!error }) !== "current"));
  // After a lost connection, notes on a sign-off wait until it is known to be open still.
  const unconfirmed = $derived(!!ref.commit && projects.decisionsStale);
  const editable = $derived(!!draft && !!view && usable && timed && !outdated && !unconfirmed && view.problem !== "unreadable");
  const displayed = $derived(editing ?? current);
  const marker = $derived(displayed && size && !playing && !seeking && editable
    ? annotations?.toView(displayed.shape, zoomBox(zoom.z, { x: 0, y: 0, width, height }), size) : null);
  const number = $derived((view?.notes.findIndex(n => n.id === (editing?.id ?? selected)) ?? -1) + 1 || (view?.notes.length ?? 0) + 1);

  // Subscribe even when the record is missing, so existing notes remain readable.
  // Rebind to natural dimensions after decode. A changed size invalidates stored pins.
  $effect(() => {
    const store = annotations;
    if (!store || ref.project_id !== project.id || model) return;
    // Ignore metadata-only list refreshes while editing. Do not silently reload another
    // window's base while the user has an unfinished change.
    const valid = mediaStatus === "current";
    const media = valid ? untrack(() => b) : undefined;
    const dimensions = size;
    draftError = "";
    try {
      const target = media && dimensions
        ? store.bindVisual(project.id, media, dimensions, ref.commit)
        : store.listDrafts(project.id).drafts.find(d =>
          d.target.visual_id === ref.visual_id && d.target.commit === ref.commit)?.target;
      if (!target) return;
      const opened = untrack(() => store.openDraft(target));
      draft = opened;
      const unsubscribe = opened.subscribe(value => view = value);
      return () => { unsubscribe(); draft = undefined; view = undefined; };
    } catch (e) { draftError = String(e); }
  });

  function reveal(shape: Shape) {
    if (!annotations || !size) return;
    const look = () => annotations!.toView(shape, zoomBox(zoom.z, { x: 0, y: 0, width, height }), size!);
    let box = look();
    if (!box || !width) return;
    if (box.x < 0 || box.y < 0 || box.x > width || box.y > height) { zoom.reset(); box = look()!; }
    if (!reference) return;
    const x = box.x * 100 / width;
    if (flipped ? x > 90 : x < 10) mode(false);
    else split = flipped ? Math.max(split, x + 5) : Math.min(split, x - 5);
  }

  function jump(note: Note, edit: boolean) {
    if (editing || !editable) return;
    if (note.time !== null) {
      if (!canSeek(note.time, duration)) {
        message = "This frame is outside the visible duration. Check the original preview.";
        return;
      }
      seek(note.time);
    }
    message = "";
    selected = note.id;
    reveal(note.shape);
    if (edit) {
      if (reference) mode(false);
      editing = { id: note.id, shape: { ...note.shape }, text: note.text, time: note.time };
      void tick().then(() => textField?.focus());
    } else stage?.scrollIntoView({ block: "nearest" });
  }

  function begin() {
    if (!editable || editing || seeking) return;
    pause();
    const at = player ? frame ?? player.currentTime : null;
    if (at !== null && !canSeek(at, duration)) { message = "Seek to a frame before the end."; return; }
    message = "";
    selected = null;
    if (reference) mode(false);
    const x = .5;
    editing = { time: at, shape: { kind: "point", x, y: .5 }, text: "" };
    void tick().then(() => placement?.focus());
  }

  function clickPin(e: MouseEvent) {
    if (!editing || !size || !stage || !editable) return;
    if (!e.detail) { textField?.focus(); return; }
    const point = annotations?.toMedia({ x: e.clientX, y: e.clientY }, zoomBox(zoom.z, stage.getBoundingClientRect()), size);
    if (!point) { message = "Choose a point inside the picture."; return; }
    editing.shape = { kind: "point", ...point };
    reveal(editing.shape);
    message = "";
    textField?.focus();
  }
  function movePin(e: KeyboardEvent) {
    if (!editing || !editable || e.ctrlKey || e.metaKey || e.altKey) return;
    if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(e.key)) return;
    e.preventDefault();
    const axis = e.key === "ArrowUp" || e.key === "ArrowDown" ? "y" : "x";
    const amount = (e.shiftKey ? .1 : .01) * (e.key === "ArrowUp" || e.key === "ArrowLeft" ? -1 : 1);
    editing.shape[axis] = Math.max(0, Math.min(1, editing.shape[axis] + amount));
    reveal(editing.shape);
  }
  function save() {
    if (!editing || !editable || !draft || !editing.text.trim()) return;
    if (editing.time !== null && !canSeek(editing.time, duration))
      throw Error("That frame is no longer available.");
    const note = { ...editing, text: editing.text.trim(), shape: { ...editing.shape } };
    if (note.id) {
      draft.update(note.id, { shape: note.shape, text: note.text });
      selected = note.id;
    } else selected = draft.add(note);
    editing = null;
  }

  let sending = $state(false);
  let outcome = $state<{ text: string; failed: boolean } | null>(null);
  const noSend = $derived(project.coordinator_account_id ? "" : "This project has no coordinator to send notes to.");
  /** Without `only`, everything the coordinator hasn't got. */
  async function send(only?: readonly Note[]) {
    if (!draft || !view || sending) return;
    const to = draft;
    const { notes, target } = view;
    const list = only ?? notes.filter(n => n.sent_at === undefined);
    if (!list.length) return;
    const numbered = list.map(n => ({ number: notes.findIndex(x => x.id === n.id) + 1, text: n.text, time: n.time, at: { x: n.shape.x, y: n.shape.y } }));
    const still = !!b && !outdated && kind(b) === "image";
    sending = true;
    outcome = null;
    try {
      const from = (projects.threads[project.id] ?? []).find(t => t.id === item?.thread_id);
      await sendNotes(project, {
        name: visualName({ id: target.visual_id, mime: target.mime, caption: item && title(item) }, from, target.commit), notes: numbered,
        picture: still ? () => markedPicture(target.visual_id, numbered) : undefined,
      });
      outcome = { text: "Sent to the coordinator. The answer comes in the project chat.", failed: false };
    } catch (e) {
      outcome = { text: `Not sent. ${e instanceof Error ? e.message : String(e)} Your notes are kept here.`, failed: true };
      return;
    } finally { sending = false; }
    try { to.markSent(list); } catch { /* The project was removed meanwhile. */ }
  }

  export const discardNote = () => ask("Discard the unfinished note?", { ok: "Discard", cancel: "Keep writing", danger: true });
  export function hasEditor() { return !!editing; }
  export function escape() {
    if (editing) {
      if (!editing.text) editing = null;
      else void discardNote().then(yes => { if (yes) editing = null; });
    } else if (expanded) expanded = false;
    else return false;
    return true;
  }
</script>

<svelte:document onvisibilitychange={() => { if (document.hidden) pause(); }} />
<svelte:window onpagehide={pause} />

{#snippet actions()}
  {#if !model}<ZoomControls {zoom} disabled={!size} />{/if}
  <button class="ghost expand" aria-label={expanded ? "Exit full size" : "Full size"} onclick={() => expanded = !expanded}><Icon name="expand" size={21}/></button>
  {#if editable && !expanded}
    <button class="primary addNote" disabled={!!editing || seeking} onclick={begin}>
      <Icon name={editing ? "place" : "notes"}/>{editing ? "Placing pin" : "Add note"}
    </button>
  {/if}
{/snippet}

<section class="workspace" class:expanded inert={blocked}>
  <div class="top">
    <div class="title">
      <h1 title={item ? title(item) : ref.visual_id}>{item ? (reference && thread ? thread.title : title(item)) : "Missing media"}</h1>
      <div class="meta">
        {#if thread}T{thread.number} ·&nbsp;{/if}{item ? format(item) : short(ref.visual_id)}
        {#if size && !failure} · {size.width} × {size.height}{/if}
      </div>
    </div>
    <button class="mobile" onclick={openMedia}><Icon name="menu"/>Media</button>
    {#if !model && !failure && !expanded}
      <div class="mode">
        <button aria-pressed={!comparing} disabled={!!editing} onclick={() => mode(false)}><Icon name="preview"/>Preview</button>
        <button aria-pressed={comparing} disabled={!!editing || !timed}
          title={timed ? undefined : "Play this video to the end once to compare it"} onclick={() => mode(true)}><Icon name="compare"/>Compare</button>
      </div>
    {/if}
    {#if expanded}<button class="ghost" onclick={() => expanded = false}>Exit full size <Icon name="close"/></button>{/if}
  </div>
  {#if comparing && !failure && !reference}
    <div class="pick">
      {#if options.length}
        <label>Compare with
          <select bind:this={picker} onchange={e => choose(e.currentTarget.value)}>
            <option value="">Choose {video ? "a video" : "an image"}…</option>
            {#each options as v (v.id)}<option value={v.id}>{label(v)}</option>{/each}
          </select>
        </label>
      {:else}This project has no other {video ? "videos" : "images"} to compare.{/if}
    </div>
  {/if}
  <!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions -->
  <div class="stage" class:failed={!!failure} bind:this={stage} bind:clientWidth={width} bind:clientHeight={height}
    class:flipped class:zoomable={!model && !failure} class:zoomed={zoom.zoomed} class:dragging={zoom.dragging} {@attach zoom.stage}
    role="group" tabindex={model || failure ? undefined : 0} aria-label={model || failure ? undefined : "Picture. Plus and minus zoom, zero shows all of it, arrow keys move it."}
    onkeydown={e => { if (e.target === e.currentTarget && !model && !failure) zoom.key(e); }}
    style:--zoom={zoom.transform} style:--split={split + "%"} style:--ratio={size ? size.width + "/" + size.height : "16/9"}>
    {#if failure || !b}
      <div class="notice" role="status">
        <h2>{mediaStatus === "stale" ? "Stale revision" : mediaStatus === "unsupported" ? "Unsupported media" : "Media unavailable"}</h2>
        <p>{failure}</p>
        <button onclick={() => { refresh(); select(ref); }}>Retry</button>
      </div>
    {:else if model}
      {#if !blocked}<ModelViewer url={visualUrl(b.id)} mime={b.mime} />{/if}
    {:else}
      <Picture visual={b} {ready} failed={msg => { pause(); error = msg; }} {muted}
        onduration={measure} ontime={sync} onstill={snapshot} onstop={pause} frame={at => frame = at} />
      {#if !size}<div class="notice" role="status">Loading preview…</div>{/if}
      {#if a && pair && reference}
        {#key key(reference)}
          <div class="clip">
            <Picture visual={a} ready={compareReady} onduration={measureReference} onstill={() => { if (a && other?.paused) poster(a.id, thumbnail(other)); }} failed={msg => { pause(); compareError = msg; }} onstop={pause} />
          </div>
        {/key}
        {#if !compared}<div class="notice" role="status">Loading comparison…</div>{/if}
        <div class="labels">
          <label class="badge"><b>A</b><span>{title(a)}</span>⌄
            <select aria-label="Reference media A" value={a.id} disabled={!!editing} onchange={e => choose(e.currentTarget.value)}>
              {#each options as v (v.id)}<option value={v.id}>{label(v)}</option>{/each}
            </select>
          </label>
          <span class="badge" title={label(b)}><b>B</b><span>{title(b)}</span></span>
        </div>
        <div class="divider"><span><Icon name="arrows" size={26}/></span></div>
        <input class="split" type="range" aria-label="Comparison divider" min="0" max="100" step="1"
          value={split} aria-valuetext={split + "% from left"} disabled={!!editing}
          oninput={e => { split = Math.min(95, Math.max(5, e.currentTarget.valueAsNumber)); selected = null; }}/>
      {:else if reference}
        <div class="notice" role="status">
          {compareError || "The reference is missing or stale. Choose another revision."}
          <button onclick={() => mode(true)}>Choose reference</button>
        </div>
      {/if}
      {#if editing && editable}
        <button class="placement" data-pans bind:this={placement} aria-label="Place pin. Arrow keys move, Enter edits, Escape cancels."
          onkeydown={movePin} onclick={clickPin}></button>
      {/if}
      {#if marker}
        <div class="pin" class:left={marker.x > width - 50} class:up={marker.y > height - 50}
          style:left={marker.x + "px"} style:top={marker.y + "px"}><span>{number}</span></div>
      {/if}
    {/if}
  </div>

  {#if !failure && b}
    {#if video && player}
      <Transport poster={still} {time} {duration} {playing} {muted} {selected} {actions}
        notes={outdated ? [] : editing && !editing.id ? [...(view?.notes ?? []), {id:"new", time:editing.time}] : view?.notes ?? []} disabled={!usable || !!editing}
        onplay={play} onmute={() => muted = !muted} onseek={seek}
        onselect={id => { const note = view?.notes.find(n => n.id === id); if (note) jump(note, false); }} />
    {:else if !model || !expanded}
      <div class="still">{@render actions()}</div>
    {/if}
    {#if editing}
      <div class="hint"><span>Move pin with arrow keys · Enter to edit · Esc to cancel</span></div>
      <span class="sr" aria-live="polite">X {Math.round(editing.shape.x * 100)}%, Y {Math.round(editing.shape.y * 100)}%</span>
    {:else if reference && pair}
      <div class="hint"><span>Drag divider or use ← →</span>
        <button class="ghost" onclick={() => { flipped = !flipped; split = 100 - split; selected = null; }}><Icon name="swap"/>Swap sides</button>
      </div>
    {/if}
  {/if}
  {#if message}<p role="status">{message}</p>{/if}
  {#if b?.feedback}<p class="feedback">Your feedback · {b.feedback}</p>{/if}
</section>
<aside class="notes" aria-label="Frame notes" inert={blocked || expanded}>
  <div class="heading"><h2>Frame notes</h2>{#if view}<b>{view.notes.length}</b>{/if}
    <div class="privacy"><Icon name="lock" size={16}/> Kept on this device until you send them</div>
  </div>
  <div class="source">
    {#if reference}<b>B</b>{/if}
    <strong>{item ? title(item) : "Original media"}</strong><span class="mono" title={ref.visual_id}>ID {short(ref.visual_id)}</span>
  </div>
  {#if commits.length || ref.commit}
    <label class="small">Note revision
      <select disabled={!item || !!editing} value={ref.commit ?? ""} onchange={e => item && select(revision(item, e.currentTarget.value || null), reference)}>
        <option value="">Gallery upload</option>
        {#each commits as d (d.id)}<option value={d.signoff_sha}>Sign-off · {d.signoff_sha}</option>{/each}
        {#if ref.commit && !commits.some(d => d.signoff_sha === ref.commit)}
          <option value={ref.commit}>Stale · {ref.commit}</option>
        {/if}
      </select>
    </label>
  {/if}
  {#if model}
    <p>3D views move as you orbit. Frame notes are available on images and videos.</p>
  {:else if !annotations}
    <p role="status">Frame notes are unavailable in this build.</p>
  {:else if draftError}
    <p role="alert">{draftError}</p>
  {:else if draft && view}
    {#if outdated}<p role="status">These notes belong to the original revision. Pins are hidden.</p>{/if}
    {#if unconfirmed && !outdated}<p role="status">Waiting to confirm that this sign-off is still open.</p>{/if}
    {#if ref.mime === "image/gif" || ref.mime === "image/webp"}<p class="small">Notes apply to the whole image, including any animation.</p>{/if}
    <Notes {view} {draft} {editable} {selected} bind:editing bind:textField {jump} {save} {send} {sending} {outcome} blocked={noSend} cancel={() => editing = null} />
  {:else if failure}
    <p class="muted">No notes found for this revision.</p>
  {/if}
  {#if thread}
    <button class="ghost thread" disabled={!!editing}
      onclick={() => { if (thread) app.view = { kind: "thread", id: thread.id, projectId: project.id }; }}>
      Open thread <Icon name="open"/>
    </button>
  {/if}
</aside>

<style>
  .workspace, .notes { padding: 25px clamp(18px, 2.25vw, 36px); min-width: 0; overflow: auto; }
  .top, .mode, .still, .hint, .heading, .privacy, .source, button, .badge, .labels { display: flex; align-items: center; gap: 9px; }
  .top { gap: 14px; margin-bottom: 20px; justify-content: space-between; flex-wrap: wrap; }
  .title { flex: 1; min-width: 140px; line-height: 1.3; }
  h1, .source strong, .badge span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  h1 { font-size: 1.8rem; letter-spacing: -.025em; margin: 0 0 4px; }
  .meta, .privacy, .hint { color: var(--muted); font-size: .84rem; }
  .mode { gap: 0; padding: 3px; border-radius: 11px; border: 1px solid var(--border); background: var(--surface); }
  .mode button { background: transparent; border: none; padding: 7px 14px; }
  button { border-radius: 8px; font-size: .88rem; font-weight: 570; justify-content: center; }
  .mode button[aria-pressed=true] { color: var(--accent-text); background: var(--accent); }
  .pick { margin: 0 0 15px; }
  .stage { position: relative; isolation: isolate; overflow: hidden; border-radius: 14px; background: var(--surface); width: 100%; aspect-ratio: var(--ratio); max-height: max(300px, 100dvh - 405px); }
  .zoomable { cursor: zoom-in; user-select: none; touch-action: pan-y; }
  .stage:focus-visible { outline: 3px solid var(--accent); outline-offset: 2px; }
  .zoomed { cursor: grab; touch-action: none; }
  .dragging { cursor: grabbing; }
  .stage > :global(:is(img, video)), .clip > :global(:is(img, video)) { transform: var(--zoom); }
  .clip, .placement, .notice { position: absolute; inset: 0; width: 100%; height: 100%; }
  .clip { background: var(--surface); clip-path: inset(0 calc(100% - var(--split)) 0 0); }
  .flipped .clip { clip-path: inset(0 0 0 var(--split)); }
  .notice { display: flex; align-items: center; justify-content: center; flex-direction: column; background: var(--surface); text-align: center; padding: 16px; gap: 10px; overflow-y: auto; }
  h2, .notice p { margin: 0; }
  .labels { position: absolute; top: 15px; left: 15px; right: 15px; justify-content: space-between; }
  .flipped .labels { flex-direction: row-reverse; }
  .badge { position: relative; padding: 6px 10px 6px 7px; border-radius: 8px; font-size: .83rem; max-width: 45%; background: #211b1de6; color: white; }
  .badge select { position: absolute; inset: 0; opacity: 0; cursor: pointer; height: 100%; }
  .badge:focus-within { outline: 3px solid white; }
  .badge b, .source b { padding: 2px 6px; border-radius: 4px; background: var(--surface); color: var(--text); }
  .source b { background: var(--accent); color: var(--accent-text); }
  .divider { position: absolute; height: 100%; width: 3px; background: white; top: 0; left: var(--split); transform: translateX(-50%); display: grid; place-content: center; }
  .divider span, .pin span { display: grid; place-items: center; border-radius: 50%; width: 40px; height: 40px; background: white; color: #251e22; box-shadow: 0 2px 6px #211b1d66; }
  .split { appearance: none; position: absolute; top: 50%; left: 0; transform: translateY(-50%); height: 50%; width: 100%; padding: 0; margin: 0; border: none; background: transparent; cursor: ew-resize; opacity: 0;
    /* Only the line takes the pointer. The rest of the picture is for zooming and moving. */
    clip-path: inset(0 calc(100% - var(--split) - 26px) 0 calc(var(--split) - 26px)); }
  .stage:has(.split:focus-visible) .divider span { outline: 3px solid var(--accent); box-shadow: 0 0 0 6px white; }
  .stage .placement, .stage .placement:hover { cursor: crosshair; background: transparent; border: none; }
  .placement:focus-visible { outline: 3px solid white; outline-offset: -5px; box-shadow: inset 0 0 0 7px var(--accent); }
  .pin { pointer-events: none; position: absolute; transform: translate(-50%,-50%); width: clamp(24px,3.4vw,48px); aspect-ratio: 1; border-radius: 50%; border: 2px solid white; box-shadow: 0 0 0 2px #492940, inset 0 0 0 1px #492940; }
  .pin span { position: absolute; color: var(--accent-text); background: var(--accent); top: 93%; left: 93%; width: 30px; height: 30px; border: 2px solid white; font-weight: 700; font-size: .9rem; }
  .pin::before { content:""; position:absolute; width: 22px; height: 2px; background: var(--accent); box-shadow:0 0 0 1px white; transform:rotate(45deg); left: 77%; top: 100%; }
  .pin.up::before, .pin.left::before { display:none; }
  .pin.up span { top: auto; bottom: 93%; }
  .pin.left span { left: auto; right: 93%; }
  .still { justify-content: flex-end; margin-top: 16px; }
  .hint { justify-content: space-between; margin-top: 15px; flex-wrap: wrap; }
  .hint button, .thread { color: var(--accent); padding: 4px; }
  .expanded { position: absolute; inset: 0; background: var(--bg); z-index: 4; display: flex; flex-direction: column; }
  .expanded .stage { max-height: none; min-height: 200px; flex: 1; }
  .mobile { display: none; }
  .notes { background: var(--sidebar); border-left: 1px solid var(--border); display: flex; flex-direction: column; padding: 26px 19px; gap: 14px; }
  .notes > :global(*) { flex: none; }
  .heading { flex-wrap: wrap; }
  .privacy { width: 100%; gap: 5px; }
  .notes p { margin: 0; }
  .mode button:disabled[aria-pressed=true], .addNote:disabled { opacity: .88; }
  .notes h2 { font-size: 1.15rem; }
  .heading b { font-size: .82rem; background: var(--selected); color: var(--accent); padding: 2px 8px; border-radius: 50%; }
  .source { padding-top: 17px; margin-top: 7px; border-top: 1px solid var(--border); font-size: .88rem; gap: 7px; }
  .source .mono { font-size: .72rem; white-space: nowrap; color: var(--muted); }
  .notes p, .feedback { overflow-wrap: anywhere; }
  .thread { margin-top: auto; border-top: 1px solid var(--border); padding: 19px 0 6px; justify-content: space-between; border-radius: 0; }
  .sr { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); }
  @media (max-width: 950px) {
    .workspace { padding: 17px 16px; }
    .mobile { display: flex; }
    .top { margin-bottom: 15px; }
    h1 { font-size: 1.4rem; }
    .mode { width: 100%; }
    .mode button { flex: 1; }
    .notes { border: 0; border-top: 1px solid var(--border); padding: 18px 16px; gap: 12px; }
    .source { padding-top: 0; margin-top: 0; border: 0; }
    .privacy { font-size: .75rem; margin-left: auto; width: auto; }
    .notes h2 { font-size: 1.06rem; }
    .notes > :global(.note.current) { order: -1; }
    .notes > .heading, .notes > .source, .notes > label, .notes > :global([role="alert"]) { order: -2; }
    .hint button { font-size: .8rem; }
    .stage { border-radius: 10px; }
    .stage.failed { aspect-ratio: auto; min-height: 190px; }
    .notice p { font-size: .89rem; }
    .badge { font-size: .71rem; padding: 4px 7px; gap: 5px; }
    .labels { left: 9px; right: 9px; top: 9px; }
    .divider span { width: 33px; height: 33px; }
    .hint { font-size: .75rem; margin-top: 5px; }
    .addNote { padding: 6px 9px; gap: 5px; }
    .workspace:has(.placement) .hint { margin-top: 10px; }
    .workspace:has(.placement) .mode { display: none; }
    .expand { padding: 6px; }
    .pin span { width: 24px; height: 24px; font-size: .76rem; }
  }
</style>
