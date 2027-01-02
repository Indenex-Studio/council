<script lang="ts">
  import { ask } from "../../ask";
  import Icon from "./Icon.svelte";
  import type { Draft, DraftView, Note, Shape } from "./annotations";
  import { formatTime } from "./time";

  let { view, draft, editable, selected, editing = $bindable(), textField = $bindable(), jump, cancel, save, send, sending, blocked, outcome }:
    { view: DraftView; draft: Draft; editable: boolean; selected: string | null;
      editing: { id?: string; time: number | null; shape: Shape; text: string } | null;
      textField?: HTMLTextAreaElement; jump: (note: Note, edit: boolean) => void;
      cancel: () => void; save: () => void;
      send: (notes?: readonly Note[]) => void; sending: boolean; /** Why nothing can be sent. */ blocked: string;
      outcome: { text: string; failed: boolean } | null } = $props();
  let error = $state("");
  const unsent = $derived(view.notes.filter(n => n.sent_at === undefined));
  const percent = (v: number) => Math.round(v * 10000) / 100;
  const stamp = (t: number | null) => t === null ? "Image" : formatTime(t);
  const problems = {
    unavailable: "Local storage is unavailable. Some notes may be missing.",
    unreadable: "This saved draft is damaged or uses a newer format.",
    full: "Local storage is full. Free space in Your notes, then retry.",
    conflict: "Another window changed this draft.",
  };
  function act(change: () => void) {
    error = "";
    try { change(); } catch (e) { error = e instanceof Error ? e.message : String(e); }
  }
  async function sure(question: string, ok: string, change: () => void) {
    if (await ask(question, { ok, danger: true })) act(change);
  }
  function sendThis() {
    const before = new Set(view.notes);
    const { id } = editing!;
    save();
    // Only the note that was being written. Other drafts wait for their own button.
    const note = view.notes.find(n => id ? n.id === id : !before.has(n));
    if (note) send([note]);
  }
  function position(axis: "x" | "y", input: HTMLInputElement) {
    const n = input.valueAsNumber;
    if (editing && Number.isFinite(n) && n >= 0 && n <= 100) editing.shape[axis] = n / 100;
  }
</script>

{#if !view.saved}
  <p role="alert">Not saved. Closing this window will lose your latest edits.</p>
{/if}
{#if view.problem}
  <div class="problem" role="alert">
    {problems[view.problem]}
    {#if view.problem === "conflict" || view.problem === "unreadable"}
      <button onclick={() => sure("Replace the stored draft with the notes shown here?", "Replace", () => draft.resolve("mine"))}>Replace stored draft</button>
      {#if view.problem === "conflict"}
        <button onclick={() => sure("Lose unsaved changes and use the stored draft?", "Use stored draft", () => draft.resolve("stored"))}>Use stored draft</button>
      {/if}
    {:else}
      <button onclick={() => act(() => draft.retry())}>Retry</button>
    {/if}
  </div>
{/if}
{#if error}<p role="alert">{error}</p>{/if}
{#if editing}
  <form class="note current" onsubmit={(e) => { e.preventDefault(); act(save); }}>
    <div class="line">
      <b>{editing.id ? "Edit note" : "New note"}</b>
      <span class="mono">{stamp(editing.time)}</span>
    </div>
    <textarea aria-label="Note" bind:this={textField} value={editing.text} oninput={e => { if (editing) editing.text = e.currentTarget.value; }} maxlength="4000" rows="2"
      placeholder="What needs attention?" required></textarea>
    <div class="coords">
      <Icon name="place" />
      {#each ["x", "y"] as axis}
        {@const key = axis === "x" ? "x" : "y"}
        <label>{key.toUpperCase()}
          <input type="number" aria-label={key.toUpperCase() + " position in percent"} min="0" max="100" required step="any"
            value={percent(editing.shape[key])} oninput={e => position(key, e.currentTarget)} />%
        </label>
      {/each}
    </div>
    <button type="button" class="primary send" disabled={!editable || !editing.text.trim() || sending || !!blocked} onclick={() => act(sendThis)}>Send to coordinator</button>
    <div class="line">
      <button type="button" class="ghost" onclick={cancel}>Cancel</button>
      <button type="submit" class="ghost" disabled={!editable || !editing.text.trim()}>Keep draft</button>
    </div>
    {#if blocked}<p class="small muted">{blocked}</p>{/if}
  </form>
{/if}
{#each view.notes as note, index (note.id)}
  <article class="note" class:current={note.id === selected && !editing}>
    <div class="line">
      <button class="ghost jump" aria-label={"Show note " + (index + 1) + " at " + stamp(note.time)}
        onclick={() => jump(note, false)} disabled={!editable || !!editing}>
        <span>{index + 1}</span><b class="mono">{stamp(note.time)}</b>
      </button>
      <div class="tools">
        <button class="ghost" aria-label={"Edit note " + (index + 1)} disabled={!editable || !!editing || note.shape.kind !== "point"}
          onclick={() => jump(note, true)}><Icon name="edit" size={15}/></button>
        <button class="ghost" aria-label={"Remove note " + (index + 1)} disabled={!!editing}
          onclick={() => { const { id } = note; void sure("Remove this note?", "Remove", () => draft.remove(id)); }}><Icon name="close" size={16}/></button>
      </div>
    </div>
    <p>{note.text}</p>
    <div class="state small" class:sent={note.sent_at !== undefined}>
      {note.sent_at === undefined ? "Not sent" : "Sent " + new Date(note.sent_at).toLocaleString()}</div>
    <div class="coords mono"><Icon name="place" size={15}/> X {percent(note.shape.x)}% &nbsp; Y {percent(note.shape.y)}%</div>
  </article>
{:else}
  {#if !editing && !view.problem}
  <p class="small muted">Use Add note to mark a spot on this {view.target.mime.startsWith("video/") ? "frame" : "image"}.</p>
  {/if}
{/each}
{#if outcome}<p role={outcome.failed ? "alert" : "status"}>{outcome.text}</p>{/if}
{#if unsent.length && !editing}
  <button class="primary send" disabled={sending || !!blocked} onclick={() => send()}>{sending ? "Sending…" : unsent.length === 1 ? "Send note to coordinator" : `Send ${unsent.length} notes to coordinator`}</button>
  {#if blocked}<p class="small muted">{blocked}</p>{/if}
{/if}
{#if view.canUndo || view.notes.length || !view.saved}
  <div class="line footer">
    <button class="ghost" disabled={!view.canUndo || !!editing} onclick={() => act(() => draft.undo())}><Icon name="undo" size={16}/> Undo</button>
    <button class="ghost" disabled={!!editing} onclick={() => sure("Permanently delete all notes and undo history for this revision?", "Delete", () => draft.discard())}>Discard draft</button>
  </div>
{/if}

<style>
  .note { padding: 13px 14px; background: var(--surface); border: 1px solid var(--border); border-radius: 12px; overflow-wrap: anywhere; }
  .note.current { background: var(--bg); border-color: var(--accent); box-shadow: inset 0 0 0 .5px var(--accent); }
  .note p { margin: 9px 0 13px; white-space: pre-wrap; }
  .send { justify-content: center; width: 100%; }
  .state { color: var(--warn); margin-bottom: 8px; }
  .state.sent { color: var(--muted); }
  .line, .coords, .tools, .coords label, button { display: flex; align-items: center; }
  .line { justify-content: space-between; gap: 5px; flex-wrap: wrap; font-size: .88rem; }
  .tools { margin-left: auto; }
  button { font-size: .85rem; gap: 6px; padding: 7px; }
  .jump { padding: 1px; gap: 8px; }
  .jump span { border-radius: 50%; display: grid; place-items: center; min-width: 26px; height: 26px; background: var(--sidebar); }
  .current .jump span { background: var(--accent); color: var(--accent-text); }
  .jump .mono { color: var(--accent); }
  .coords { gap: 7px; color: var(--muted); }
  form .coords { margin: 0 0 15px; font-size: .85rem; }
  .coords label { min-width: 0; flex: 1; padding: 3px 5px; border: 1px solid var(--border); border-radius: 7px; }
  input { color: var(--text); background: transparent; border: 0; padding: 3px 0; min-width: 0; text-align: center; appearance: textfield; }
  input::-webkit-inner-spin-button { appearance: none; }
  textarea { margin: 12px 0; display: block; resize: vertical; }
  [role="alert"] { color: var(--warn); font-size: .9rem; }
  .problem button { margin-top: 6px; }
  .jump:disabled { opacity: 1; }
  @media(max-width: 950px) {

    form.note { padding: 11px 13px; }
    form .coords { margin-bottom: 8px; }
    textarea { margin: 7px 0; }
  }
  .footer button { color: var(--accent); }
</style>
