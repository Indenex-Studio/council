/** Display only. Keep the unrounded seconds for seeking and binding notes. */
export function formatTime(seconds: number, milliseconds = true): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "–:–";
  const ms = Math.round(seconds * 1000);
  const two = (n: number) => String(Math.floor(n)).padStart(2, "0");
  const hours = ms >= 3600000 ? two(ms / 3600000) + ":" : "";
  const fraction = milliseconds ? "." + String(ms % 1000).padStart(3, "0") : "";
  return hours + two((ms / 60000) % 60) + ":" + two((ms / 1000) % 60) + fraction;
}
