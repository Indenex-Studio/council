<script lang="ts">
  import { FIELDS, GROUPS, type Assumptions, type Field, type Group, type Problem, type Rounding } from "../../lib/design/economy";
  import Basis from "../../lib/design/Basis.svelte";
  let { a, problems, groups, open = false, plain = false, onchange }: {
    a: Assumptions; problems: Problem[]; groups: Group[]; open?: boolean; plain?: boolean; onchange: (next: Assumptions) => void;
  } = $props();
  const uid = $props.id();
  const shown = $derived(GROUPS.filter(g => groups.includes(g.id)));
  const problem = (key: Problem["key"]) => problems.find(p => p.key === key)?.message;
  // What was typed stays as typed ("2.0" on the way to 2.05) for as long as it means the stored number.
  // An empty or broken number is stored as NaN, which the check below the field explains.
  let typed = $state<Partial<Record<string, string>>>({});
  const number = (field: Field, text: string) => { const n = text.trim() === "" ? NaN : Number(text) * (field.scale ?? 1); return field.scale ? Math.round(n * 1000) / 1000 : n; };
  const text = (field: Field) => {
    const t = typed[field.key], stored = a[field.key];
    return t !== undefined && Object.is(number(field, t), stored) ? t : Number.isFinite(stored) ? String(stored / (field.scale ?? 1)) : "";
  };
  function set(field: Field, input: HTMLInputElement) { typed[field.key] = input.value; onchange({ ...a, [field.key]: number(field, input.value) }); }
  const hunts = (value: string) => value.trim() === "" ? [] : value.split(",").map(x => x.trim() === "" ? NaN : Number(x));
  const huntText = $derived(typed.hunts !== undefined && String(hunts(typed.hunts)) === String(a.hunts) ? typed.hunts : a.hunts.join(", "));
  const invalid = (key: Problem["key"]) => ({ "aria-invalid": problem(key) ? true as const : undefined, "aria-describedby": problem(key) ? `${uid}-${key}-p` : undefined });
</script>

{#snippet error(key: Problem["key"])}{#if problem(key)}<span class="problem" id="{uid}-{key}-p">{problem(key)}</span>{/if}{/snippet}
{#snippet fields(group: Group)}
  <div class="fields">
    {#if group === "buy"}
      <div class="field"><label for="{uid}-purchase">What it is</label><div class="wide"><input id="{uid}-purchase" type="text" maxlength="80" value={a.purchase} oninput={e => onchange({ ...a, purchase: e.currentTarget.value })} {...invalid("purchase")} /></div>{@render error("purchase")}</div>
    {/if}
    {#each FIELDS.filter(f => f.group === group) as field (field.key)}
      <div class="field">
        <label for="{uid}-{field.key}">{field.label}{#if field.help}<small>{field.help}</small>{/if}</label>
        <div class="value"><input id="{uid}-{field.key}" type="number" min={field.min / (field.scale ?? 1)} max={field.max / (field.scale ?? 1)} step={1 / (field.scale ?? 1)} value={text(field)} oninput={e => set(field, e.currentTarget)} {...invalid(field.key)} /><span>{field.unit}</span></div>
        {#if field.slide}<input class="slide" type="range" min={field.min} max={field.slide} value={Number.isFinite(a[field.key]) ? a[field.key] : 0} aria-label="{field.label}, slider" aria-valuetext="{text(field)} {field.unit}" oninput={e => onchange({ ...a, [field.key]: Number(e.currentTarget.value) })} />{/if}
        {@render error(field.key)}
      </div>
      {#if field.key === "hunterShare"}
        <div class="field"><label for="{uid}-hunts">Pay for each party hunt in the week<small>For each hunter, with commas between them.</small></label>
          <div class="value"><input id="{uid}-hunts" type="text" inputmode="numeric" value={huntText} oninput={e => { typed.hunts = e.currentTarget.value; onchange({ ...a, hunts: hunts(typed.hunts) }); }} {...invalid("hunts")} /><span>copper</span></div>{@render error("hunts")}</div>
      {:else if field.key === "stallFee"}
        <div class="field"><label for="{uid}-rounding">Part of a copper is rounded</label>
          <div class="value"><select id="{uid}-rounding" value={a.rounding} onchange={e => onchange({ ...a, rounding: e.currentTarget.value as Rounding })}><option value="nearest">to the nearest copper</option><option value="down">down</option><option value="up">up</option></select></div>{@render error("rounding")}</div>
      {/if}
    {/each}
  </div>
{/snippet}

{#each shown as g (g.id)}
  {#if plain}{@render fields(g.id)}
  {:else}
    <details open={open || problems.some(p => FIELDS.some(f => f.group === g.id && f.key === p.key) || p.key === "hunts" && g.id === "made")}>
      <summary><b>{g.title}</b> {#if g.proposed}<Basis basis="hypothesis" />{/if}<span class="muted">{g.about}</span></summary>
      {@render fields(g.id)}
    </details>
  {/if}
{/each}

<style>
  details { border-bottom: 1px solid var(--border); }
  summary { cursor: pointer; padding: 14px 0; }
  summary .muted { display: block; padding-left: 16px; }
  .fields { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(100%, 236px), 1fr)); gap: 18px 28px; padding: 6px 0 22px; align-items: start; }
  .field { display: grid; gap: 6px; }
  label { font-weight: 550; }
  small { display: block; font-size: 13px; font-weight: 400; color: var(--muted); }
  .value { display: flex; align-items: center; gap: 10px; }
  .value input { width: 120px; min-height: 38px; flex: none; }
  .wide input, select { min-height: 38px; }
  .value span { color: var(--muted); }
  .slide { width: 100%; accent-color: var(--accent); min-height: 24px; margin: 0; }
  [aria-invalid] { border-color: var(--bad); }
  .problem { color: var(--bad); }
</style>
