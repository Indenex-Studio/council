// Council Remote in the browser: the installable app, notifications, and the narrow layout.
import { isRemote, onEvent } from "./api.svelte";

export const layout = $state({ narrow: false, navOpen: false });

export const notify = $state({
  supported: typeof window !== "undefined" && "Notification" in window,
  permission: (typeof window !== "undefined" && "Notification" in window ? Notification.permission : "denied") as NotificationPermission,
});

let reg: ServiceWorkerRegistration | null = null;

export function startRemote() {
  const mq = window.matchMedia("(max-width: 760px)");
  const apply = () => (layout.narrow = mq.matches);
  apply();
  mq.addEventListener("change", apply);
  if (!isRemote) return;
  if ("serviceWorker" in navigator) {
    navigator.serviceWorker.register("/sw.js").then((r) => (reg = r), () => {});
  }
  // Council's own notifications (a worker needs you, finished, failed…), while this page is open
  // in the background. Phones may pause a page that's been hidden for long.
  void onEvent<{ title: string; body: string }>("notify", (n) => {
    if (notify.permission !== "granted" || document.visibilityState === "visible") return;
    if (reg) void reg.showNotification(n.title, { body: n.body, icon: "/icon-256.png", tag: n.title });
    else new Notification(n.title, { body: n.body, icon: "/icon-256.png" });
  });
}

export async function askNotifications() {
  if (!notify.supported) return;
  notify.permission = await Notification.requestPermission();
}
