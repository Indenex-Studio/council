// The Design Studio's commands for `npm run dev`, over the invented sample. Never part of the app.
import { mockPlan } from "./planMock";
import { sample } from "./sample";
import type { DesignState, Entry, Evidence, ImportPreview, StoredFile } from "./types";

const now = Date.now();
let state: DesignState = {
  enabled: true, current: sample.revision,
  revisions: [{ id: sample.revision, label: sample.label, imported_at: now - 3_600_000, files: 14, bytes: 412_000 }],
  entries: [
    { id: "e1", kind: "note", subject: "fang", revision: sample.revision, data: { text: "Two testers sold their first fang at once. Ask why." }, by: "You", created_at: now - 7_200_000, updated_at: now - 7_200_000 },
    { id: "e2", kind: "stage", subject: "trial", revision: sample.revision, data: { stage: "Playtest", review: true }, by: "You", created_at: now - 86_400_000, updated_at: now - 86_400_000 },
    { id: "e3", kind: "stage", subject: "craft", revision: sample.revision, data: { stage: "Design" }, by: "You", created_at: now - 86_400_000, updated_at: now - 86_400_000 },
    { id: "e4", kind: "stage", subject: "iron-knife", revision: sample.revision, data: { stage: "Released" }, by: "You", created_at: now - 86_400_000, updated_at: now - 86_400_000 },
  ],
};

/** Drawn on the spot, so that no picture has to be in the repository. */
function drawing(path: string): string {
  const id = path.replace(/^.*\/|\.\w+$/g, "");
  const hue = [...id].reduce((h, c) => (h * 31 + c.charCodeAt(0)) % 360, 7);
  const shapes: Record<string, string> = {
    "m-fang": `<path d="M210 330C260 210 350 130 470 110 420 200 380 300 250 350Z" fill="#efe2c4" stroke="#6b5138" stroke-width="6"/>`,
    "m-fox": `<path d="M130 330l60-120-10-80 60 50 90-10 60-50 0 90 80 60 40 60Z" fill="#b8643a" stroke="#4c2c1d" stroke-width="6"/><circle cx="265" cy="225" r="9" fill="#221"/><circle cx="345" cy="222" r="9" fill="#221"/>`,
    "m-handle": `<rect x="120" y="205" width="360" height="52" rx="24" fill="#a67b4f" stroke="#4c3320" stroke-width="6"/>${Array.from({ length: 9 }, (_, i) => `<path d="M${180 + i * 28} 203l18 56" stroke="#e6d3a8" stroke-width="9"/>`).join("")}`,
    "m-knife-a": `<path d="M300 210C380 120 470 100 520 110 480 190 400 250 310 255Z" fill="#efe2c4" stroke="#6b5138" stroke-width="6"/><path d="M90 235q40-50 80-10t80-10l60-5v46l-60 8q-40 40-80 8t-80 10Z" fill="#8c5f3a" stroke="#432b1b" stroke-width="6"/>`,
    "m-knife-b": `<path d="M300 205C380 120 470 100 520 110 480 190 400 250 310 255Z" fill="#efe2c4" stroke="#6b5138" stroke-width="6"/><rect x="100" y="205" width="212" height="50" rx="22" fill="#a67b4f" stroke="#432b1b" stroke-width="6"/>`,
    "m-iron": `<path d="M290 200h220l40 26-40 28H290Z" fill="#9aa1a6" stroke="#33383c" stroke-width="6"/><rect x="110" y="200" width="190" height="52" rx="16" fill="#6f4c31" stroke="#2e1e13" stroke-width="6"/>`,
  };
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 640 440" width="1280" height="880"><rect width="640" height="440" fill="hsl(${hue} 28% 82%)"/><ellipse cx="320" cy="375" rx="230" ry="22" fill="hsl(${hue} 20% 66%)"/>${shapes[id] ?? `<circle cx="320" cy="220" r="90" fill="hsl(${hue} 35% 50%)"/>`}</svg>`;
  return "data:image/svg+xml," + encodeURIComponent(svg);
}

const evidence: Evidence[] = [
  { url: "https://github.com/example/sample-game/pull/12", kind: "pull", access: "ok", title: "Open the orchard gate", state: "merged", number: 12, head: "2".repeat(40), mergeCommit: "3".repeat(40), checks: "passed", labels: ["quest"], boardStatus: "In playtest", release: null, checkedAt: now },
  { url: "https://github.com/example/sample-game/pull/7", kind: "pull", access: "ok", title: "Iron knife", state: "merged", number: 7, head: "4".repeat(40), mergeCommit: "5".repeat(40), checks: "passed", labels: [], boardStatus: "Done", release: { tag: "v0.4", url: "https://github.com/example/sample-game/releases/tag/v0.4", publishedAt: "2026-12-01T10:00:00Z" }, checkedAt: now },
  { url: "https://github.com/example/sample-game/issues/15", kind: "issue", access: "ok", title: "Fang knife for beginners", state: "open", number: 15, labels: ["design"], boardStatus: "Todo", checkedAt: now },
];

export const isDesign = (cmd: string) => cmd.startsWith("design_");
/** `undefined` means: not a Design Studio command. */
export async function mockDesign(cmd: string, a: Record<string, unknown>, changed: (projectId: string) => void, planChanged: (projectId: string) => void): Promise<unknown> {
  if (cmd.startsWith("design_plan")) return mockPlan(cmd, a, () => planChanged(String(a.projectId)));
  switch (cmd) {
    case "design_get": return state;
    case "design_enable": state = { ...state, enabled: !!a.enabled }; changed(String(a.projectId)); return state;
    case "design_preview": return { revision: "sample-v3", label: "Sample, version 3", files: 15, bytes: 430_000, added: ["art/m-den.webp"], changed: ["data/records.json", "docs/using-fangs.md"], removed: ["docs/old-prices.md"], renamed: [["docs/orchard.md", "docs/flooded-orchard.md"]], skipped: [{ path: "guide.html", reason: "Interactive pages aren't imported. Open them in your browser." }], same: false } satisfies ImportPreview;
    case "design_import": state = { ...state, current: sample.revision }; return state;
    case "design_cancel": return null;
    case "design_switch": state = { ...state, current: String(a.revision) }; return state;
    case "design_clear": state = { ...state, current: null, revisions: [] }; changed(String(a.projectId)); return state;
    case "design_files": return [] satisfies StoredFile[];
    case "design_texts": return [];
    case "design_media": return drawing(String(a.path));
    case "design_entry_save": {
      const e = a.entry as Entry & { id: string | null };
      const old = state.entries.find(x => x.id === e.id);
      if (old?.kind === "decision") throw "Decisions can't be changed. Add a new one that replaces it.";
      const saved = { ...e, id: e.id ?? crypto.randomUUID(), by: "You", created_at: old?.created_at ?? Date.now(), updated_at: Date.now() } as Entry;
      state = { ...state, entries: [saved, ...state.entries.filter(x => x.id !== saved.id)] };
      return saved;
    }
    case "design_entry_delete": state = { ...state, entries: state.entries.filter(x => x.id !== a.id) }; return null;
    case "design_evidence": return (a.urls as string[]).map(url => evidence.find(e => e.url === url) ?? { url, kind: "other", access: "missing", checkedAt: Date.now() } satisfies Evidence);
  }
}
