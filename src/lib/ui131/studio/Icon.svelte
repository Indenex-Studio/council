<script lang="ts">
  const paths = {
    close: "M6 6L18 18 M18 6L6 18",
    plus: "M12 5V19M5 12H19",
    lock: "M7 10V7A5 5 0 0 1 17 7V10M6 10H18Q20 10 20 12V19Q20 21 18 21H6Q4 21 4 19V12Q4 10 6 10ZM12 14V17",
    place: "M12 2V7M12 17V22M2 12H7M17 12H22M20 12a8 8 0 1 1-16 0 8 8 0 1 1 16 0",
    expand: "M3 9V4H8M16 4H21V9M21 15V20H16M8 20H3V15",
    swap: "M3 8H20L16 4M21 16H4L8 20",
    arrows: "M8 8L4 12 8 16M16 8L20 12 16 16",
    preview: "M2 12Q12 -3 22 12Q12 27 2 12M15 12a3 3 0 1 0-6 0 3 3 0 1 0 6 0",
    compare: "M12 2V22M9 5H4Q2 5 2 7V17Q2 19 4 19H9M15 5H20Q22 5 22 7V17Q22 19 20 19H15M6 9V15",
    menu: "M3 3H10V10H3ZM14 3H21V10H14ZM3 14H10V21H3ZM14 14H21V21H14Z",
    edit: "M4 20L5 15 17 3 21 7 9 19 4 20ZM14 6L18 10",
    undo: "M4 10H14a5 5 0 1 1 0 10H9M9 5L4 10 9 15",
    notes: "M21 11A9 9 0 1 1 4 16L2 21 8 19M3 12a9 9 0 0 1 18 0M8 12H16M12 8V16",
    open: "M6 18 18 6M7 6H18V17",
  };
  let { name, size = 18 }: { name: keyof typeof paths; size?: number } = $props();
</script>

<svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8"
  stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d={paths[name]} /></svg>
