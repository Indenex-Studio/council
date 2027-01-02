// What the user writes on a picture or video goes to the coordinator as an ordinary message in the project chat.
import { api, visualUrl, type Project, type Visual } from "./api.svelte";
import { app } from "./state.svelte";
import { formatTime } from "./ui131/studio/time";

/** A note to send. `number` is the one the page shows beside it. */
export interface SentNote { number: number; text: string; time?: number | null; at?: { x: number; y: number } }
export interface About {
  /** What is noted on, in words: `the picture "Bridge" (media ID …)`. */
  name: string;
  notes: readonly SentNote[];
  /** Uploads a copy of the picture for the message. Null, or a failure, sends the words alone. */
  picture?: () => Promise<string | null>;
}

const percent = (n: number) => Math.round(n * 100) + "%";
const oneLine = (s: string) => s.replace(/\s+/g, " ").trim();

/** How a shared visual is named to the coordinator, which knows it by its ID. */
export function visualName(v: Pick<Visual, "id" | "mime"> & { caption?: string }, from?: { number: number } | null, commit?: string | null) {
  const caption = oneLine(v.caption ?? "");
  const facts = [`media ID ${v.id}`, from ? `from T${from.number}` : "", commit ? `sign-off of commit ${commit}` : ""].filter(Boolean).join(", ");
  return `the ${v.mime.startsWith("video/") ? "video" : "picture"}${caption ? ` "${caption}"` : ""} (${facts})`;
}

export function notesMessage({ name, notes }: Pick<About, "name" | "notes">, pictured: boolean) {
  const lines = notes.map(n => {
    const where = [n.time == null ? "" : `at ${formatTime(n.time)}`, n.at ? `${percent(n.at.x)} from the left, ${percent(n.at.y)} from the top` : ""].filter(Boolean).join(", ");
    return `${n.number}. ${where ? `(${where}) ` : ""}${n.text.trim().replace(/\n/g, "\n   ")}`;
  });
  const marks = pictured ? notes.some(n => n.at) ? " The numbers on the attached copy show where." : " A copy is attached." : "";
  return `My ${notes.length === 1 ? "note" : "notes"} on ${name}.${marks}\n\n${lines.join("\n")}`;
}

// One per unconfirmed send. Trying again must carry the same ID and attachment, or it could arrive twice.
const attempts = new Map<string, { id: string; images: string[]; sending: boolean }>();

/** The names Council reads as a message for the second seat (`mentions_reviewer` in coordinator.rs). */
const secondSeat = (project: Project) => ["reviewer", app.accounts.find(a => a.id === project.reviewer_account_id)?.name]
  .filter((n): n is string => !!n).map(n => "@" + n.toLowerCase());

/**
 * `words` is the message, told whether a copy of the picture goes with it. Resolves with what to tell the user once it is
 * delivered. Rejects when it wasn't, or when that isn't known.
 */
export async function tellCoordinator(project: Project, words: (pictured: boolean) => string, picture?: () => Promise<string | null>): Promise<string> {
  if (!project.coordinator_account_id) throw Error("This project has no coordinator. Choose one in the project's settings.");
  const seats: [string, string | null, boolean] = [project.coordinator_account_id, project.reviewer_account_id, !!project.both_reply];
  const key = JSON.stringify([project.id, seats, words(false)]);
  let attempt = attempts.get(key);
  if (attempt?.sending) throw Error("This is already being sent.");
  const fresh = !attempt;
  // getRandomValues works on non-HTTPS Remote too.
  attempt ??= { id: Array.from(crypto.getRandomValues(new Uint8Array(16)), n => n.toString(16).padStart(2, "0")).join(""), images: [], sending: false };
  attempts.set(key, attempt);
  attempt.sending = true;
  try {
    if (fresh) {
      const copy = await picture?.().catch(() => null);
      if (copy) attempt.images = [copy];
    }
    const text = words(!!attempt.images.length);
    await api.projectChatSend(project.id, text, attempt.images, seats, attempt.id);
    attempts.delete(key);
    const only = project.reviewer_account_id && !project.both_reply && secondSeat(project).some(n => text.toLowerCase().includes(n));
    return `Sent to the ${only ? "reviewer, whom it mentions" : "coordinator"}. The answer comes in the project chat.`;
  } catch (e) {
    // The coordinator's session or model is another one since the first try, so this ID can never be delivered
    // (`bind` in outgoing.rs). The user has just been told to check the chat. Their next press is a new message.
    if (String(e).includes("recipients changed")) attempts.delete(key);
    throw e;
  } finally { attempt.sending = false; }
}

export function sendNotes(project: Project, about: About): Promise<string> {
  // A caption must not choose who reads the note. Only the user's own words may.
  const name = secondSeat(project).reduce((s, n) => s.replace(new RegExp(n.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "gi"), m => m.slice(1)), about.name);
  return tellCoordinator(project, pictured => notesMessage({ name, notes: about.notes }, pictured), about.picture);
}

const LONGEST = 2000;

/** A copy of a shared image with each note's number where the note points. */
export async function markedPicture(visualId: string, notes: readonly SentNote[]): Promise<string | null> {
  const response = await fetch(visualUrl(visualId));
  if (!response.ok) return null;
  const image = await createImageBitmap(await response.blob());
  try {
    const scale = Math.min(1, LONGEST / Math.max(image.width, image.height));
    const canvas = document.createElement("canvas");
    canvas.width = Math.max(1, Math.round(image.width * scale));
    canvas.height = Math.max(1, Math.round(image.height * scale));
    const c = canvas.getContext("2d");
    if (!c) return null;
    // JPEG has no transparency, and would show it black.
    c.fillStyle = "#fff";
    c.fillRect(0, 0, canvas.width, canvas.height);
    c.drawImage(image, 0, 0, canvas.width, canvas.height);
    const r = Math.max(9, Math.min(canvas.width, canvas.height) * .025);
    c.textAlign = "center";
    c.textBaseline = "middle";
    c.font = `bold ${r * 1.2}px sans-serif`;
    for (const { number, at } of notes) {
      if (!at) continue;
      const x = at.x * canvas.width, y = at.y * canvas.height;
      // A ring leaves the spot itself visible. Its number stands beside it, inside the picture.
      const nx = x + (x + r * 3.2 > canvas.width ? -r * 2.1 : r * 2.1), ny = Math.min(canvas.height - r, Math.max(r, y));
      for (const [color, width] of [["#fff", r * .5], ["#d6006c", r * .25]] as const) {
        c.strokeStyle = color;
        c.lineWidth = width;
        c.beginPath();
        c.arc(x, y, r * .8, 0, Math.PI * 2);
        c.stroke();
      }
      c.fillStyle = "#d6006c";
      c.beginPath();
      c.arc(nx, ny, r, 0, Math.PI * 2);
      c.fill();
      c.fillStyle = "#fff";
      c.fillText(String(number), nx, ny);
    }
    return await api.chatImageAdd(canvas.toDataURL("image/jpeg", .9));
  } finally { image.close(); }
}
