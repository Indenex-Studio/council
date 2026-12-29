<script lang="ts">
  // The question that ask() in ask.ts shows. A native modal dialog is in front of everything, another dialog included.
  import { onMount } from "svelte";
  import type { AskOptions } from "./ask";

  let { question, detail, ok, cancel = "Cancel", danger = false, answer }: AskOptions & { question: string; answer: (yes: boolean) => void } = $props();
  const uid = $props.id();
  let dialog: HTMLDialogElement, no: HTMLButtonElement, yes: HTMLButtonElement;
  let done = false;

  function finish(value: boolean) {
    if (done) return;
    done = true;
    dialog.close?.();
    answer(value);
  }
  onMount(() => {
    if (dialog.showModal) dialog.showModal();
    else dialog.open = true;
    (danger ? no : yes).focus({ preventScroll: true });
  });
  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !e.isComposing) {
      // Only this question closes, not what it was opened from.
      e.preventDefault();
      e.stopPropagation();
      finish(false);
    } else if (e.key === "Enter" && e.repeat) e.preventDefault(); // still held down from opening the question
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<dialog bind:this={dialog} class="ask" role="alertdialog" aria-labelledby="{uid}-q" aria-describedby={detail ? uid + "-d" : undefined}
  oncancel={e => { e.preventDefault(); finish(false); }} onclose={() => { if (!done && !dialog.open) finish(false); /* else raiseQuestion() showed it again */ }} onkeydown={onKey}>
  <p class="question" id="{uid}-q">{question}</p>
  {#if detail}<p class="detail" id="{uid}-d">{detail}</p>{/if}
  <div class="buttons">
    <button type="button" bind:this={no} onclick={() => finish(false)}>{cancel}</button>
    <button type="button" bind:this={yes} class={danger ? "danger" : "primary"} onclick={() => finish(true)}>{ok}</button>
  </div>
</dialog>

<style>
  dialog { box-sizing: border-box; width: min(440px, calc(100vw - 32px)); max-height: calc(100% - 32px); overflow: auto; margin: auto; padding: 20px;
    color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); box-shadow: 0 12px 40px rgb(0 0 0 / .25); }
  dialog::backdrop { background: rgb(0 0 0 / .4); }
  p { margin: 0; white-space: pre-line; overflow-wrap: anywhere; line-height: 1.45; }
  .question { font-weight: 600; }
  .detail { margin-top: 8px; color: var(--muted); font-size: .93rem; }
  .buttons { display: flex; flex-wrap: wrap; justify-content: flex-end; gap: 8px; margin-top: 20px; }
  .buttons button { min-height: 38px; padding: 7px 16px; }
  .danger { border-color: currentColor; font-weight: 600; }
</style>
