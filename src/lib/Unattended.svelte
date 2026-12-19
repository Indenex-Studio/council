<script lang="ts">
  import { onMount } from "svelte";
  import { api, type UnattendedWindow } from "./api.svelte";

  const local = (d: Date) => new Date(d.getTime() - d.getTimezoneOffset() * 60000).toISOString().slice(0, 16);
  const morning = new Date();
  if (morning.getHours() >= 8) morning.setDate(morning.getDate() + 1);
  morning.setHours(8, 0, 0, 0);
  let start = $state("");
  let end = $state(local(morning));
  let current = $state<UnattendedWindow | null>(null);
  let now = $state(Date.now());
  let busy = $state(false);
  let error = $state("");
  let pending = $derived(current && current.cancelled === null && current.report === null);

  async function refresh() {
    current = await api.unattendedGet();
    now = Date.now();
  }

  async function change(cancelId?: string) {
    busy = true;
    error = "";
    try {
      if (cancelId) await api.unattendedCancel(cancelId);
      else {
        const from = start ? Date.parse(start) : null;
        const to = Date.parse(end);
        if ((from !== null && from < Date.now()) || !(to > (from ?? Date.now()))) {
          throw "Choose a future start or clear it to start now. The end must follow the start.";
        }
        await api.unattendedSchedule(from, to);
        start = "";
      }
      await refresh();
    } catch (e) { error = String(e); }
    finally { busy = false; }
  }

  onMount(() => {
    const check = () => { if (!busy) void refresh().catch(e => error = String(e)); };
    check();
    const timer = setInterval(check, 5000);
    return () => clearInterval(timer);
  });
</script>

<section class="card">
  <strong>Unattended work</strong>
  <p class="small muted">One window for all projects, in local time. Council keeps existing approval rules, holds questions for you and silences worker notifications. Keep Council open to run work. If you close it, monitoring resumes when you reopen it.</p>
  {#if current}
    <div class="small">
      {current.cancelled !== null ? "Cancelled" : current.report !== null ? "Morning report" : now < current.starts ? "Scheduled" : now < current.ends ? "Active" : "Preparing report"}
      · {new Date(current.starts).toLocaleString()} – {new Date(current.ends).toLocaleString()}
    </div>
    {#if current.report}
      <div class="report small">{current.report}</div>
      <span class="small muted">Answer questions and review approval cards in the corresponding project.</span>
    {/if}
  {/if}
  {#if pending && current}
    <div class="row">
      <button disabled={busy || now >= current.ends} onclick={() => change(current?.id)}>Cancel window</button>
      <span class="small muted">Running workers continue under normal settings.</span>
    </div>
  {:else}
    <div class="row fields">
      <label>Start · blank for now<input type="datetime-local" bind:value={start} /></label>
      <label>End and report<input type="datetime-local" bind:value={end} /></label>
      <button class="primary" disabled={busy || !end} onclick={() => change()}>Schedule window</button>
    </div>
    <span class="small muted">Scheduling takes effect immediately, separately from Save.</span>
  {/if}
  {#if error}<div role="alert">{error}</div>{/if}
</section>

<style>
  section { display: grid; gap: 10px; padding: 14px; margin-bottom: 16px; }
  p { margin: 0; }
  .fields { flex-wrap: wrap; align-items: end; }
  label { display: grid; gap: 5px; font-size: 0.9em; }
  .report { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 16rem; overflow: auto; }
</style>
