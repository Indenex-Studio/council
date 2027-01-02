<script lang="ts">
  // Notes on a picture, or on a moment of a video.
  import { api, type Project } from "../../lib/api.svelte";
  import { ask } from "../../lib/ask";
  import { sendNotes } from "../../lib/pictureNotes";
  import { formatTime } from "../../lib/ui131/studio/time";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { Entry, Media } from "../../lib/design/types";

  let { studio, project, media, time, marked = $bindable(null), onseek }: { studio: Studio; project: Project; media: Media; time: number; marked?: string | null; onseek: (at: number) => void } = $props();
  const video = $derived(media.kind === "video");
  const sorted = (list: Entry<"note">[]) => list.slice().sort((a, b) => (a.data.at ?? -1) - (b.data.at ?? -1) || a.created_at - b.created_at);
  const notes = $derived(sorted(studio.entries("note", media.id)));
  let text = $state(""), pinned = $state(true), problem = $state(""), sent = $state(""), busy = $state(false);
  let editing = $state<string | null>(null), changed = $state("");

  async function run(work: () => Promise<unknown>) {
    if (busy) return;
    busy = true;
    problem = sent = "";
    try { await work(); } catch (e) { problem = `This wasn't saved. ${e}`; } finally { busy = false; }
  }
  const blocked = $derived(project.coordinator_account_id ? "" : "This project has no coordinator to send notes to.");
  async function add(send: boolean) {
    if (!text.trim()) return;
    let saved: Entry<"note"> | undefined;
    await run(async () => {
      saved = await studio.save("note", media.id, { text: text.trim(), ...(video && pinned ? { at: time } : {}) });
      text = "";
    });
    if (send && saved) await tell(saved);
  }
  async function tell(n: Entry<"note">) {
    if (busy) return;
    busy = true;
    problem = sent = "";
    // The note may be on an earlier import, whose file can differ from the one that is open.
    const { revision } = n;
    const open = revision === studio.snapshot?.revision;
    try {
      await sendNotes(project, {
        name: `the ${media.kind === "video" ? "video" : "picture"} "${media.title}" in the Design Studio (${media.path}${open ? "" : ", written on an earlier import"})`,
        notes: [{ number: 1, text: n.data.text, time: n.data.at }],
        picture: open && !video ? async () => api.chatImageAdd(await api.designMedia(studio.projectId, revision, media.path)) : undefined,
      });
    } catch (e) { problem = `The note is saved, but it wasn't sent. ${e instanceof Error ? e.message : e}`; busy = false; return; }
    sent = "Sent to the coordinator. The answer comes in the project chat.";
    try { await studio.save("note", n.subject, { ...n.data, sent: Date.now() }, n.id, revision); }
    catch (e) { problem = `The note was sent, but Council couldn't mark it as sent. ${e}`; }
    finally { busy = false; }
  }
  const change = (n: Entry<"note">) => run(async () => { if (changed.trim() && changed.trim() !== n.data.text) await studio.save("note", media.id, { ...n.data, text: changed.trim(), sent: undefined }, n.id); editing = null; });
  async function remove({ id }: Entry<"note">) {
    if (await ask("Remove this note?", { ok: "Remove", detail: "This can't be undone.", danger: true })) await run(() => studio.remove(id));
  }
</script>

<h3>Notes</h3>
<ul>
  {#each notes as n (n.id)}
    <li class:marked={marked === n.id}>
      {#if n.data.at !== undefined}<button class="time" onclick={() => { marked = n.id; onseek(n.data.at!); }}>{formatTime(n.data.at)}</button>{/if}
      {#if editing === n.id}
        <textarea rows="2" bind:value={changed} aria-label="Change this note"></textarea>
        <div class="row"><button class="primary" disabled={busy} onclick={() => change(n)}>Save</button><button onclick={() => (editing = null)}>Cancel</button></div>
      {:else}
        <p>{n.data.text}</p>
        <div class="foot muted"><span>{n.by}, {new Date(n.created_at).toLocaleDateString()}{n.revision !== studio.snapshot?.revision ? ", written on an earlier import" : ""}{n.data.sent ? ", sent to the coordinator" : ""}</span>
          {#if !n.data.sent}<button disabled={busy || !!blocked} title={blocked || undefined} onclick={() => tell(n)}>Send to coordinator</button>{/if}
          <button class="ghost" onclick={() => { editing = n.id; changed = n.data.text; }}>Change</button><button class="ghost" disabled={busy} onclick={() => remove(n)}>Remove</button></div>
      {/if}
    </li>
  {:else}<li class="muted none">No notes yet.</li>{/each}
</ul>
<form onsubmit={e => { e.preventDefault(); void add(true); }}>
  <textarea rows="2" bind:value={text} aria-label="New note" placeholder={video ? "What happens here?" : "Write a note about this picture"}></textarea>
  <div class="row">
    <button type="submit" class="primary" disabled={busy || !text.trim() || !!blocked}>Send to coordinator</button>
    <button type="button" disabled={busy || !text.trim()} onclick={() => add(false)}>Only save</button>
    {#if video}<label><input type="checkbox" bind:checked={pinned} /> At {formatTime(time)}</label>{/if}
  </div>
  {#if blocked}<p class="muted">{blocked}</p>{/if}
  {#if sent}<p role="status" class="muted">{sent}</p>{/if}
  {#if problem}<p role="alert" class="problem">{problem}</p>{/if}
</form>

<style>
  h3 { font-size: 17px; margin: 0 0 10px; }
  ul { list-style: none; margin: 0 0 14px; padding: 0; display: grid; gap: 12px; }
  li { padding: 2px 0 2px 14px; border-left: 3px solid var(--border); }
  li.marked { border-color: var(--accent); }
  li.none { border: none; padding: 0; }
  li p { margin: 0; font-size: 15px; line-height: 1.55; white-space: pre-wrap; overflow-wrap: anywhere; }
  .time { font-family: var(--mono); font-size: 13px; padding: 2px 8px; margin-bottom: 4px; }
  .foot { display: flex; align-items: center; gap: 4px; font-size: 13px; flex-wrap: wrap; }
  .foot span { margin-right: 6px; }
  .foot button { padding: 2px 8px; }
  form { display: grid; gap: 8px; }
  textarea { padding: 9px 11px; border-radius: 9px; resize: vertical; }
  p { margin: 0; }
  .row { display: flex; flex-wrap: wrap; gap: 12px; align-items: center; margin-top: 4px; }
  label { display: flex; gap: 6px; align-items: center; }
  .problem { color: var(--bad); margin: 0; }
</style>
