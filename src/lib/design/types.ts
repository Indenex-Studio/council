// The Design Studio's data contract. Everything a view shows comes from a Snapshot (read-only, rebuilt from
// the imported files) or from an Entry (what people write in Council). The two are never mixed.

/** Where a fact comes from. A revision is the snapshot's own label, a commit is where the file came from. */
export interface SourceRef { path: string; anchor?: string; revision: string; commit?: string }
/** How sure Council is. `source`: stated by a source file. `name`: two display names match, identity isn't proven.
 *  `forecast`: calculated from source values. `hypothesis`: a proposal or test value. */
export type Basis = "source" | "name" | "forecast" | "hypothesis";
/** Implementation state a source states about a record. Undefined means that nothing says so. */
export type EvidenceState = "proposal" | "implemented" | "playtest" | "released";
export type Stage = "Concept" | "Design" | "Development" | "Playtest" | "Released";

export interface Fact { label: string; value: string; basis: Basis; source?: SourceRef }
export interface Ingredient { name: string; record?: string; count: number; /** Recipe input coefficient, not inventory mass. */ qualityWeight?: number }
export interface DesignRecord {
  id: string;
  /** monster, material, component, recipe, weapon, armour, item, effect, profession, quest, dungeon, place, system … */
  kind: string;
  title: string;
  summary?: string;
  state?: EvidenceState;
  profession?: string;
  location?: string;
  owner?: string;
  rarity?: string;
  rank?: number;
  station?: string;
  tool?: string;
  minigame?: string;
  /** Items made by one run of a recipe or process. */
  yield?: number;
  needs?: Ingredient[];
  tags?: string[];
  facts?: Fact[];
  /** What should be known and isn't, in plain words. Shown as missing, never filled in. */
  missing?: string[];
  media?: string[];
  source: SourceRef;
}
export type Rel = "drops" | "inputTo" | "makes" | "refinesTo" | "hasEffect" | "usedBy" | "canBeUsedIn" | "requires" | "teaches" | "locatedIn" | "relatedTo";
export interface Edge { from: string; rel: Rel; to: string; count?: number; basis: Basis; note?: string; source?: SourceRef }

/** A document. `markdown` is untrusted text: only render it through lib/Markdown.svelte. */
export interface Page { id: string; title: string; path: string; system?: string; state?: EvidenceState; owner?: string; date?: string; headings: { id: string; level: number; title: string }[]; markdown: string; pinned?: boolean }

export interface Media {
  id: string; title: string; path: string; kind: "image" | "video";
  /** concept art, or evidence from the game. */
  role: "concept" | "model" | "animation" | "screenshot" | "gameplay";
  /** SHA-256 of the exact bytes. Decisions about a picture are bound to it. */
  sha256: string; bytes: number; origin?: string; records?: string[]; compareWith?: string;
}

export interface RankRow { rank: number; title: string; /** Best quality this rank can reach, 0–100. */ cap: number; /** Multipliers against rank 0. */ time: number; fatigue: number; steps: number; bowls: number; batch: number }

export interface QuestNode {
  id: string;
  kind: "notice" | "condition" | "party" | "explore" | "combat" | "search" | "choice" | "return" | "reward" | "end";
  title: string; text?: string;
  /** Flags that have to be set, or (with a leading "!") unset, to enter. */
  requires?: string[]; sets?: string[]; records?: string[]; x?: number; y?: number;
}
export interface QuestLink { from: string; to: string; label?: string; requires?: string[]; sets?: string[] }
export interface QuestGraph { id: string; title: string; summary?: string; state?: EvidenceState; basis: Basis; start: string; nodes: QuestNode[]; links: QuestLink[] }

/** A link between a record and GitHub, as a source or a person states it. What GitHub itself says is `Evidence`. */
export interface DeliveryLink { record: string; url: string; note?: string }

/** One row of expected results that came with an economy study, for checking the simulator. */
export interface EconomyReference {
  rows: Record<string, string | number>[];
  /** Untrusted. Read only through readStudy in economy.ts, which keeps known names and right types. */
  assumptions?: unknown; mixes?: unknown; cases?: unknown; caseColumns?: unknown; fees?: unknown;
}

export interface Snapshot {
  schema: 1; project: string;
  /** The revision ID Council stores the files under. */
  revision: string; label: string; date?: string; commits: Record<string, string>;
  records: DesignRecord[]; edges: Edge[]; pages: Page[]; media: Media[];
  ranks: RankRow[]; quests: QuestGraph[]; delivery: DeliveryLink[]; economy?: EconomyReference;
  /** Seed decisions that came with the files. Not made in Council. */
  decisions: DecisionData[];
  /** Files that were left out or didn't parse. */
  problems: { path: string; reason: string }[];
}

// ---- what people write ----------------------------------------------------------------------------------
export interface NoteData { text: string; at?: number /* seconds, on a video */; /** When the coordinator got it as it reads now. */ sent?: number }
export type Verdict = "approve" | "revise" | "reject" | "defer";
/** A design decision. Never an in-game release, a code review or Council's visual sign-off. Decisions are only added. */
export interface DecisionData {
  verdict: Verdict; scope: "concept" | "design" | "in-game"; reason: string;
  alternatives?: string; tradeoffs?: string; thread?: string; supersedes?: string;
  /** The exact picture it is about. */
  media?: { id: string; sha256: string };
  by?: string; record?: string; id?: string; revision?: string;
}
/** A saved set of filters or economy assumptions. `version` belongs to the shape of `value`. */
export interface PresetData { name: string; tool: "library" | "progression" | "economy"; version: number; value: unknown }
export interface StageData { stage: Stage; review?: boolean; blocked?: string; /** GitHub links a person added. */ links?: string[] }
export type EntryKind = "note" | "decision" | "preset" | "stage";
export interface EntryDataOf { note: NoteData; decision: DecisionData; preset: PresetData; stage: StageData }
export interface Entry<K extends EntryKind = EntryKind> {
  id: string; kind: K;
  /** The record, page or media ID it is about. Null for a preset. */
  subject: string | null;
  /** The revision that was open when it was written. */
  revision: string; data: EntryDataOf[K]; by: string; created_at: number; updated_at: number;
}

// ---- commands (src-tauri/src/design) ------------------------------------------------------------------
export interface StoredFile { path: string; bytes: number; sha256: string; kind: "json" | "csv" | "markdown" | "image" | "video"; width?: number; height?: number }
export interface Revision { id: string; label: string; imported_at: number; files: number; bytes: number }
export interface DesignState { enabled: boolean; current: string | null; revisions: Revision[]; entries: Entry[] }
export interface ImportPreview {
  /** Hash of everything that would be imported. Pass it to designImport, which fails if the folder changed meanwhile. */
  revision: string; label: string; files: number; bytes: number;
  added: string[]; changed: string[]; removed: string[]; renamed: [string, string][];
  /** Left out, with the reason: interactive HTML, scripts, links, oversized or unknown files, hash mismatches. */
  skipped: { path: string; reason: string }[];
  /** Import would change nothing. */
  same: boolean;
}
/** What GitHub says right now about one link. `unknown` is never shown as a failure or as "not done". */
export interface Evidence {
  url: string; kind: "issue" | "pull" | "commit" | "release" | "other"; access: "ok" | "denied" | "missing" | "offline" | "limited";
  title?: string; state?: "open" | "closed" | "merged"; number?: number; head?: string; mergeCommit?: string;
  checks?: "passed" | "failed" | "pending" | "none"; closedAt?: string; labels?: string[]; boardStatus?: string;
  /** A published, non-draft release that contains the merge commit. Null: looked, none found. Undefined: not known. */
  release?: { tag: string; url: string; publishedAt: string; prerelease?: boolean } | null;
  checkedAt: number; message?: string;
}
