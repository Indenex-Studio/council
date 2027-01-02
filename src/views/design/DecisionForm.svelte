<script lang="ts">
  // Records one design decision. On a picture it is bound to the exact file that was open when the form appeared.
  import { untrack } from "svelte";
  import type { Project } from "../../lib/api.svelte";
  import { projects } from "../../lib/projects.svelte";
  import { decisions, history, problemWith, replaceable, SCOPE_HELP, SCOPES, scopesFor, VERDICT_ACTIONS, VERDICTS, type Decision, type Scope } from "../../lib/design/decisions";
  import { sendDecision } from "../../lib/design/sendDecision";
  import { shortHash } from "../../lib/design/gallery";
  import type { Studio } from "../../lib/design/studio.svelte";
  import type { DecisionData, Media, Verdict } from "../../lib/design/types";

  let { studio, project, subject, media, record, replaces, blocked = "", onsaved, oncancel }: {
    studio: Studio; project: Project; subject: string; media?: Media; /** The item a picture shows. */ record?: string;
    /** Start by replacing this one. */ replaces?: Decision;
    /** Why nothing can be decided right now. */ blocked?: string; onsaved?: (id: string) => void; oncancel?: () => void;
  } = $props();
  const id = $props.id();
  // What the person saw. A later import must not move the decision to other bytes.
  const seen = untrack(() => media);
  const scopes = scopesFor(seen);
  let scope = $state<Scope>(untrack(() => replaces && scopes.includes(replaces.scope) ? replaces.scope : scopes[0]));
  let verdict = $state<Verdict | null>(null);
  let reason = $state(""), alternatives = $state(""), tradeoffs = $state(""), thread = $state("");
  let problem = $state(""), told = $state(""), saving = $state(false), more = $state(false);
  const h = $derived(history(decisions(studio.snapshot, studio.state.entries)));
  const options = $derived(replaceable(h, subject, scope, seen));
  let picked = $state<string | null>(untrack(() => replaces?.id ?? null));
  // A new verdict on the same version takes the place of the last one, unless the person says otherwise.
  // A design can have several decisions that all stand.
  const target = $derived(picked === "" ? undefined : options.find(d => d.id === picked) ?? (seen ? options[0] : undefined));
  const workers = $derived((projects.threads[project.id] ?? []).filter(t => t.kind === "worker"));

  // What is said about a picture goes to the coordinator. Other decisions are only recorded.
  const sends = $derived(!!seen && !!project.coordinator_account_id);
  async function save(send: boolean) {
    if (saving) return;
    told = "";
    if (!verdict) { problem = "Choose what you decide."; return; }
    const text = (s: string) => s.trim() || undefined;
    const data: DecisionData = { verdict, scope, reason: reason.trim(), alternatives: text(alternatives), tradeoffs: text(tradeoffs), thread: text(thread), supersedes: target?.id,
      ...(seen ? { media: { id: seen.id, sha256: seen.sha256 } } : {}), ...(record ? { record } : {}) };
    problem = problemWith(data, subject, h, studio.snapshot?.media.find(m => m.id === seen?.id) ?? seen) ?? "";
    if (problem) return;
    saving = true;
    try {
      const saved = await studio.save("decision", subject, data);
      reason = alternatives = tradeoffs = thread = "";
      verdict = picked = null;
      if (send) {
        try { told = "Saved. " + await sendDecision(studio, project, { ...saved.data, id: saved.id, subject, origin: "council" }); }
        catch (e) { problem = `The decision is saved, but it wasn't sent. ${e instanceof Error ? e.message : e} You can send it again from the list of decisions.`; }
      }
      onsaved?.(saved.id);
    } catch (e) { problem = `This wasn't saved. ${e}`; }
    finally { saving = false; }
  }
</script>

<form onsubmit={e => { e.preventDefault(); void save(sends); }}>
  {#if blocked}<p class="blocked">{blocked}</p>{/if}
  <fieldset disabled={!!blocked}>
    <legend>What is this about?</legend>
    <div class="choices">
      {#each scopes as s}<label class:on={scope === s}><input type="radio" name="{id}-scope" value={s} bind:group={scope} />{SCOPES[s]}</label>{/each}
    </div>
    <p class="muted help">{SCOPE_HELP[scope]}</p>
  </fieldset>
  <fieldset disabled={!!blocked}>
    <legend>Your decision</legend>
    <div class="choices">
      {#each Object.entries(VERDICT_ACTIONS) as [v, name]}<label class:on={verdict === v}><input type="radio" name="{id}-verdict" value={v} bind:group={verdict} />{name}</label>{/each}
    </div>
  </fieldset>
  <label class="field">Why?<textarea rows="3" bind:value={reason} disabled={!!blocked} placeholder="A sentence or two for whoever reads this later"></textarea></label>
  <details bind:open={more}>
    <summary>Alternatives, tradeoffs and where it was discussed</summary>
    <label class="field">What else was considered?<textarea rows="2" bind:value={alternatives}></textarea></label>
    <label class="field">What does this cost or give up?<textarea rows="2" bind:value={tradeoffs}></textarea></label>
    <label class="field">Council thread<input type="text" bind:value={thread} list="{id}-threads" placeholder="For example T12" /></label>
    <datalist id="{id}-threads">{#each workers as t}<option value="T{t.number}">{t.title}</option>{/each}</datalist>
  </details>
  {#if options.length}
    <label class="field">Does it replace an earlier decision?
      <select value={target?.id ?? ""} onchange={e => (picked = e.currentTarget.value)}>
        {#each options as d}<option value={d.id}>Yes: {VERDICTS[d.verdict]}, “{d.reason.slice(0, 60)}”</option>{/each}
        <option value="">No, both stand</option>
      </select></label>
  {/if}
  {#if problem}<p class="problem" role="alert">{problem}</p>{/if}
  {#if told}<p class="told" role="status">{told}</p>{/if}
  <div class="end">
    <button class="primary" type="submit" disabled={saving || !!blocked}>{saving ? "Saving…" : sends ? "Save and send to coordinator" : "Save this decision"}</button>
    {#if sends}<button type="button" disabled={saving || !!blocked} onclick={() => save(false)}>Only save</button>{/if}
    {#if oncancel}<button type="button" onclick={oncancel}>Cancel</button>{/if}
  </div>
  <p class="muted help">{#if seen}Saved for exactly this version ({shortHash(seen.sha256)}).{" "}{/if}A saved decision can't be edited or deleted. You can only replace it with a new one. It doesn't merge, release or change anything in the game.</p>
</form>

<style>
  form { display: flex; flex-direction: column; gap: 18px; }
  fieldset { border: none; margin: 0; padding: 0; min-width: 0; }
  legend, .field { font-size: 14px; font-weight: 600; padding: 0; }
  .choices { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 8px; }
  .choices label { display: flex; align-items: center; gap: 8px; min-height: 38px; padding: 0 14px; border: 1px solid var(--border); border-radius: 11px; background: var(--surface); cursor: pointer; }
  .choices label.on { background: var(--selected); border-color: var(--accent); }
  .choices label:has(:focus-visible) { outline: 2px solid var(--accent); outline-offset: 1px; }
  .choices input { accent-color: var(--accent); margin: 0; }
  .field { display: block; }
  .field :is(textarea, input, select) { display: block; margin-top: 6px; font-weight: 400; padding: 9px 11px; border-radius: 9px; }
  textarea { resize: vertical; }
  details .field { margin-top: 14px; }
  summary { cursor: pointer; color: var(--muted); font-size: 14px; }
  .help { margin: 8px 0 0; font-size: 13.5px; }
  .told { margin: 0; }
  .end { display: flex; flex-wrap: wrap; gap: 10px; }
  .end button { min-height: 40px; padding: 0 18px; border-radius: 10px; }
  .end + .help { margin: -6px 0 0; }
  .problem { margin: 0; color: var(--bad); }
  .blocked { margin: 0; color: var(--warn); }
</style>
