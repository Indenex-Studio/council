<script lang="ts">
  let { name, size = 16 }: { name: string; size?: number } = $props();
  const paths: Record<string, string> = {
    chat: "M8 18H6l-3.5 3V6.5A2.5 2.5 0 0 1 5 4h14a2.5 2.5 0 0 1 2.5 2.5v9A2.5 2.5 0 0 1 19 18Z M7.5 9h9m-9 4h5",
    edit: "m4 16 12-12q2-2 4 0t0 4L8 20l-5 1Zm10-10 4 4",
    jump: "M6.5 17.5 18 6M7 6h11v11",
    bookmark: "M6 21V5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v16l-6-4Z",
    left: "m15 6-6 6 6 6", right: "m9 6 6 6-6 6", up: "m6 15 6-6 6 6", down: "m6 9 6 6 6-6",
    close: "M6 6l12 12M18 6 6 18", back: "M20 12H4m7-7-7 7 7 7", plus: "M12 5v14M5 12h14",
    none: "M4 4 20 20M9 4h9q3 0 3 3v8M4 8v13l4-3h6",
    empty: "m3 13 4-8h10l4 8v5q0 2-2 2H5q-2 0-2-2ZM3 13h5l2 3h4l2-3h5",
    search: "M18 10.5a7.5 7.5 0 1 1-15 0 7.5 7.5 0 1 1 15 0M16 16l5 5",
    aim: "M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0M14 12a2 2 0 1 1-4 0 2 2 0 1 1 4 0M12 1v3m0 16v3M1 12h3m16 0h3",
  };
</script>

<svg aria-hidden="true" width={size} height={size} viewBox="0 0 24 24" stroke="currentColor"
  stroke-linecap="round" stroke-linejoin="round" stroke-width="1.8" fill="none">
  {#if name === "grip"}
    <path stroke-width="3.5" d="M8 5h0m0 7h0m0 7h0M16 5h0m0 7h0m0 7h0" />
  {:else if name === "parked" || name === "next" || name === "doing" || name === "done"}
    <circle cx="12" cy="12" r="9" stroke-dasharray={name === "parked" ? "3 3.28" : "none"} fill={name === "done" ? "currentColor" : "none"} />
    {#if name === "doing"}<path fill="currentColor" d="M12 3a9 9 0 0 1 0 18Z" />
    {:else if name === "done"}<path stroke="var(--surface)" stroke-width="2.2" d="m7.5 12.25 3 3 6-6" />{/if}
  {:else}
    <path d={paths[name]} />
  {/if}
</svg>

<style>
  svg { flex: none; }
</style>
