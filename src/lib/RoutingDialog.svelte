<script lang="ts">
  import RoutingPanel from "./RoutingPanel.svelte";
  import { nativeRouting, type RoutingTarget } from "./orchestration";

  let { projectId, targets, label = "Model routing", disabled = false }: {
    projectId?: string | null;
    targets?: RoutingTarget[];
    label?: string;
    disabled?: boolean;
  } = $props();
  let open = $state(false);
  function show(node: HTMLDialogElement) {
    node.showModal();
    return { destroy: () => node.close() };
  }
</script>

{#if nativeRouting && (!targets || targets.length)}
  <button type="button" class="ghost" aria-haspopup="dialog" {disabled} onclick={() => (open = true)}>{label}</button>
  {#if open && !disabled}
    <dialog use:show aria-label={label} onclose={() => (open = false)}>
      <div class="row">
        <h2 class="grow">{label}</h2>
        <button type="button" onclick={e => e.currentTarget.closest("dialog")?.close()}>Close</button>
      </div>
      <RoutingPanel {projectId} {targets} />
    </dialog>
  {/if}
{/if}

<style>
  dialog { color: var(--text); background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius);
    width: min(680px, 94vw); max-height: 88vh; padding: 0 20px 20px; font-size: 14px; text-align: left; }
  dialog::backdrop { background: rgb(0 0 0 / 0.36); }
  .row { position: sticky; top: 0; background: var(--surface); padding: 14px 0; z-index: 1; }
  h2 { margin: 0; }
</style>
