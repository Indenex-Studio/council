<script lang="ts">
  const paths = {
    index: "M3 5h2m4 0h12M3 12h2m4 0h12M3 19h2m4 0h12",
    seats: "M15 21v-2a4 4 0 0 0-4-4H6a4 4 0 0 0-4 4v2M12 7a4 4 0 1 1-8 0 4 4 0 1 1 8 0ZM16 3.3a4 4 0 0 1 0 7.4M18 15.5c3 .4 4 2 4 4.5v1",
    down: "m6 9 6 6 6-6", up: "m6 15 6-6 6 6",
    plus: "M5 12h14M12 5v14", more: "M4 12h.01M12 12h.01M20 12h.01",
    save: "M6 5a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v16l-6-4-6 4z",
    park: "M14 3l7 7m-8-6-5 5-4 1-1 2 9 9 2-1 1-4 5-5M3 21l5-5",
    shield: "M12 2q4 3 9 3v5c0 6-4 10-9 12-5-2-9-6-9-12V5q5 0 9-3ZM12 8v4m0 3.7v.1",
    reply: "M9 14 4 9l5-5M4 9h10a6 6 0 0 1 6 6v5", close: "M6 6l12 12M18 6 6 18",
    check: "M4 12l5 5L20 6", send: "M12 20V4m-7 7 7-7 7 7",
  };
  let { name, size = 18 }: { name: keyof typeof paths; size?: number } = $props();
</script>

<svg viewBox="0 0 24 24" width={size} height={size} aria-hidden="true" fill="none"
  stroke="currentColor" stroke-width={name === "more" ? 4 : 1.85} stroke-linecap="round" stroke-linejoin="round">
  <path d={paths[name]} />
</svg>
