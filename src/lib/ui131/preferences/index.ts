// Typed appearance preferences for the redesign: resolving, migrating and saving them.
//
// Theme, font, text size and zoom stay in the Settings fields they already have. What has no field
// (weight, spacing, accent, project overrides) lives in one versioned record, `ui_preferences`.
//
// Saving never sends whole settings: a copy read a moment ago would undo what was changed since, such as
// turning approvals off. It needs a backend command that changes only preferences, which doesn't exist
// yet. Until then every save is refused and nothing is written.
// The contract is in docs/ui131-preferences.md.
import type { Settings } from "../../api.svelte";
import { FONTS } from "../../fonts";
import { ACCENTS, type Accent, type ThemeChoice } from "../../themes";

export const RECORD_KEY = "ui_preferences";
export const RECORD_VERSION = 1;

/** Whole numbers only, so sliders don't drift and TOML keeps them exactly. */
export interface Typography {
  /** An id from FONTS. Code is always monospaced and doesn't use it. */
  font: string;
  /** px */
  text_size: number;
  /** CSS font weight. */
  weight: number;
  /** Percent of the text size: 175 is 1.75. */
  line_height: number;
  /** Thousandths of an em: 20 is 0.02em. */
  letter_spacing: number;
  /** Thousandths of an em: 100 is 0.10em. */
  word_spacing: number;
}

/** text_size and ui_zoom match Settings::validate. The spacing ranges include what WCAG 1.4.12 asks for. */
export const BOUNDS = {
  text_size: { min: 12, max: 22 },
  ui_zoom: { min: 70, max: 175 },
  weight: { min: 300, max: 700 },
  line_height: { min: 130, max: 220 },
  letter_spacing: { min: 0, max: 120 },
  word_spacing: { min: 0, max: 300 },
} as const;

/** "classic" is how Council looked before the redesign, "open" is the redesign's Lexend Open. */
export const PRESETS = {
  classic: { font: "inter", text_size: 15, weight: 400, line_height: 162, letter_spacing: 0, word_spacing: 0 },
  open: { font: "lexend", text_size: 16, weight: 550, line_height: 175, letter_spacing: 20, word_spacing: 100 },
} as const satisfies Record<string, Typography>;
export type Preset = keyof typeof PRESETS;

const THEME_KEYS = ["theme", "theme_light", "theme_dark"] as const;
const SPACING_KEYS = ["weight", "line_height", "letter_spacing", "word_spacing"] as const;
const TYPOGRAPHY_KEYS = ["font", "text_size", ...SPACING_KEYS] as const;
const OVERRIDE_KEYS = ["accent", ...THEME_KEYS, ...TYPOGRAPHY_KEYS] as const;
/** Global values that already have a Settings field. */
const FIELD_KEYS = [...THEME_KEYS, "font", "text_size", "ui_zoom"] as const;

type SpacingKey = (typeof SPACING_KEYS)[number];
type FieldKey = (typeof FIELD_KEYS)[number];
type Values = Required<ThemeChoice> & Typography & { ui_zoom: number; accent: Accent };
type Key = keyof Values;

/** What a Settings field holds when nobody has chosen (Settings::default in settings.rs). */
const FIELD_DEFAULTS: Pick<Values, FieldKey> = {
  theme: "system", theme_light: "paper", theme_dark: "navy",
  font: PRESETS.classic.font, text_size: PRESETS.classic.text_size, ui_zoom: 100,
};

/** Settings as the app passes them around, with or without the record. */
export type PreferenceSettings = Settings & { [RECORD_KEY]?: unknown };
export type Scope = "global" | { project: string };
/** null puts a spacing value back to its preset. */
export type GlobalPatch = { accent?: Accent | null } & Partial<Pick<Values, FieldKey>> & { [K in SpacingKey]?: number | null };
/** null inherits the global value again. */
export type ProjectPatch = { [K in (typeof OVERRIDE_KEYS)[number]]?: Values[K] | null };

/**
 * - unsupported: this backend has no record and would drop one
 * - legacy: saved before the record existed (or nothing recorded yet)
 * - newer: written by a later Council; read as far as possible, never rewritten
 * - invalid: present but its version makes no sense
 */
export type RecordState = "unsupported" | "legacy" | "current" | "newer" | "invalid";

/**
 * - project, global: a stored choice
 * - unrecorded: a Settings field holding the old default. Every save wrote those, so it may or may not
 *   be a choice. It is always kept.
 * - default: nothing usable is stored
 */
export type Source = "project" | "global" | "unrecorded" | "default";

export interface PreferenceIssue {
  scope: "global" | "project";
  field: string;
  /** out_of_range values are used at the nearest bound; invalid ones are skipped. */
  problem: "invalid" | "out_of_range";
}

export interface ResolvedPreferences {
  state: RecordState;
  preset: Preset;
  /** Pass to resolveTheme() or applyThemeChoice(), which follow the OS while it is "system". */
  theme: Required<ThemeChoice>;
  accent: Accent;
  typography: Typography;
  /** Global only: it zooms the whole window. */
  ui_zoom: number;
  sources: Record<Key, Source>;
  issues: PreferenceIssue[];
}

export type PreferenceErrorCode = "invalid" | "unsupported" | "newer";
export class PreferenceError extends Error {
  constructor(readonly code: PreferenceErrorCode, message: string) {
    super(message);
    this.name = "PreferenceError";
  }
}

// ---- reading ----

type Obj = Record<string, unknown>;
const isObj = (v: unknown): v is Obj => typeof v === "object" && v !== null && !Array.isArray(v);
/** Own keys only, so a project id such as "constructor" finds nothing. */
const own = (o: unknown, k: string): unknown => (isObj(o) && Object.hasOwn(o, k) ? o[k] : undefined);

const isThemeId = (v: unknown): v is string => typeof v === "string" && /^[a-z0-9-]{1,40}$/.test(v);
const isFont = (v: unknown): v is string => FONTS.some((f) => f.id === v);
const isPreset = (v: unknown): v is Preset => typeof v === "string" && Object.hasOwn(PRESETS, v);

type Checked = { value: string | number; exact: boolean } | null;
function check(key: Key, v: unknown): Checked {
  if (key === "accent") return typeof v === "string" && Object.hasOwn(ACCENTS, v) ? { value: v, exact: true } : null;
  if (key === "font") return isFont(v) ? { value: v, exact: true } : null;
  if (key === "theme" || key === "theme_light" || key === "theme_dark") return isThemeId(v) ? { value: v, exact: true } : null;
  if (typeof v !== "number" || !Number.isFinite(v)) return null;
  const { min, max } = BOUNDS[key];
  const value = Math.min(max, Math.max(min, Math.round(v)));
  return { value, exact: value === v };
}

export function recordState(settings: PreferenceSettings | null | undefined): RecordState {
  const record = own(settings, RECORD_KEY);
  if (record === undefined || record === null) return "unsupported";
  if (!isObj(record)) return "invalid";
  const version = own(record, "version");
  if (version === undefined || version === 0) return "legacy";
  if (typeof version !== "number" || !Number.isInteger(version) || version < 0) return "invalid";
  return version > RECORD_VERSION ? "newer" : "current";
}

/**
 * The preferences to show for a project (or for no project). Project values win over global ones, value
 * by value. Pure: switching projects is another call with the same settings, and null settings (not
 * loaded, or unreadable) give Council's look from before the redesign.
 */
export function resolvePreferences(settings: PreferenceSettings | null | undefined, projectId?: string | null): ResolvedPreferences {
  const record = own(settings, RECORD_KEY);
  const issues: PreferenceIssue[] = [];
  const sources = {} as Record<Key, Source>;

  const storedPreset = own(record, "preset");
  if (storedPreset !== undefined && !isPreset(storedPreset)) issues.push({ scope: "global", field: "preset", problem: "invalid" });
  const preset = isPreset(storedPreset) ? storedPreset : "classic";

  const container = (parent: unknown, key: string, scope: PreferenceIssue["scope"]) => {
    const v = own(parent, key);
    if (v !== undefined && !isObj(v)) issues.push({ scope, field: key, problem: "invalid" });
    return v;
  };
  const global = container(record, "typography", "global");
  const projects = container(record, "projects", "project");
  const project = projectId ? container(projects, projectId, "project") : undefined;

  const take = (scope: PreferenceIssue["scope"], key: Key, raw: unknown) => {
    if (raw === undefined || raw === null) return null;
    const c = check(key, raw);
    if (!c?.exact) issues.push({ scope, field: key, problem: c ? "out_of_range" : "invalid" });
    return c;
  };
  const value = <K extends Key>(key: K): Values[K] => {
    const field = (FIELD_KEYS as readonly string[]).includes(key);
    const fallback = key === "accent" ? "default" : field ? FIELD_DEFAULTS[key as FieldKey] : PRESETS[preset][key as SpacingKey];
    // Both are checked, so a bad global value is reported even while a project hides it.
    const g = take("global", key, own(key === "accent" ? record : field ? settings : global, key));
    const p = key === "ui_zoom" ? null : take("project", key, own(project, key));
    const found = p ?? g;
    sources[key] = p ? "project" : !g ? "default" : field && g.value === fallback ? "unrecorded" : "global";
    return (found ? found.value : fallback) as Values[K];
  };

  return {
    state: recordState(settings),
    preset,
    accent: value("accent"),
    theme: { theme: value("theme"), theme_light: value("theme_light"), theme_dark: value("theme_dark") },
    typography: {
      font: value("font"), text_size: value("text_size"), weight: value("weight"),
      line_height: value("line_height"), letter_spacing: value("letter_spacing"), word_spacing: value("word_spacing"),
    },
    ui_zoom: value("ui_zoom"),
    sources,
    issues,
  };
}

/** Bundled fonts with only some weights (see the imports in fonts.ts). The others are variable. */
const STATIC_WEIGHTS: Record<string, number[]> = { atkinson: [400, 700], plex: [400, 600] };

/** CSS values for reading text. Code must keep --mono and reset both spacings, which it would inherit. */
export function typographyCss(t: Typography) {
  const weights = STATIC_WEIGHTS[t.font];
  // Left to itself the browser picks the bolder face from 501 up, which makes 550 bold in Atkinson.
  const weight = weights ? weights.reduce((a, b) => (Math.abs(b - t.weight) < Math.abs(a - t.weight) ? b : a)) : t.weight;
  return {
    fontFamily: (FONTS.find((f) => f.id === t.font) ?? FONTS[0]).stack,
    fontSize: `${t.text_size}px`,
    fontWeight: String(weight),
    lineHeight: String(t.line_height / 100),
    letterSpacing: `${t.letter_spacing / 1000}em`,
    wordSpacing: `${t.word_spacing / 1000}em`,
  };
}

// ---- changing (pure: a new Settings, or the same object when nothing changes) ----
// The results are for showing and comparing. Don't save them with settingsSet: use the store below.

/** The record ready to be changed: a legacy one is stamped and keeps the look it had. */
function writable(settings: PreferenceSettings): Obj {
  const state = recordState(settings);
  if (state === "unsupported") throw new PreferenceError("unsupported", "This version of Council can't keep text spacing or project appearance yet.");
  if (state === "newer") throw new PreferenceError("newer", "These appearance settings were saved by a newer Council. Update Council to change them.");
  const stored = own(settings, RECORD_KEY);
  const record = isObj(stored) ? stored : {};
  if (state === "current") return record;
  return { ...record, version: RECORD_VERSION, preset: isPreset(record.preset) ? record.preset : "classic" };
}

function withRecord(settings: PreferenceSettings, record: Obj): PreferenceSettings {
  return same(own(settings, RECORD_KEY), record) ? settings : { ...settings, [RECORD_KEY]: record };
}

const asObj = (v: unknown): Obj => (isObj(v) ? v : {});

/** `target` with the patch applied: null removes a value. Values this version doesn't know stay. */
function patched(target: Obj, patch: Obj): Obj {
  const out = { ...target };
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete out[k];
    else out[k] = v;
  }
  return out;
}

function withProject(record: Obj, id: string, patch: Obj): Obj {
  const projects = asObj(record.projects);
  const next = patched(asObj(own(projects, id)), patch);
  const { [id]: _, ...others } = projects;
  if (Object.keys(next).length === 0 && !Object.hasOwn(projects, id)) return record;
  return { ...record, projects: Object.keys(next).length ? { ...others, [id]: next } : others };
}

function projectOf(scope: Scope): string | null {
  if (scope === "global") return null;
  if (typeof scope?.project !== "string" || !scope.project) throw new PreferenceError("invalid", "Which project?");
  return scope.project;
}

/** Records a legacy or damaged record as current without changing what is shown. Safe to repeat. */
export function migratePreferences(settings: PreferenceSettings): PreferenceSettings {
  const state = recordState(settings);
  return state === "legacy" || state === "invalid" ? withRecord(settings, writable(settings)) : settings;
}

export function setPreferences(settings: PreferenceSettings, scope: "global", patch: GlobalPatch): PreferenceSettings;
export function setPreferences(settings: PreferenceSettings, scope: { project: string }, patch: ProjectPatch): PreferenceSettings;
export function setPreferences(settings: PreferenceSettings, scope: Scope, patch: GlobalPatch | ProjectPatch): PreferenceSettings;
export function setPreferences(settings: PreferenceSettings, scope: Scope, patch: GlobalPatch | ProjectPatch): PreferenceSettings {
  const project = projectOf(scope);
  const allowed: readonly string[] = project ? OVERRIDE_KEYS : ["accent", ...FIELD_KEYS, ...SPACING_KEYS];
  const fields: Obj = {};
  const recorded: Obj = {};
  for (const [key, v] of Object.entries(patch)) {
    if (v === undefined) continue;
    if (!allowed.includes(key)) throw new PreferenceError("invalid", `${key} can't be set here.`);
    const field = !project && (FIELD_KEYS as readonly string[]).includes(key);
    if (v === null ? field : !check(key as Key, v)?.exact) {
      const b = BOUNDS[key as keyof typeof BOUNDS] as { min: number; max: number } | undefined;
      throw new PreferenceError("invalid", b ? `${key} must be a whole number from ${b.min} to ${b.max}.` : `Unknown ${key}.`);
    }
    (field ? fields : recorded)[key] = v;
  }
  let next = settings;
  if (Object.entries(fields).some(([k, v]) => own(settings, k) !== v)) next = { ...next, ...fields };
  if (Object.keys(recorded).length) {
    const record = writable(settings);
    if (project) return withRecord(next, withProject(record, project, recorded));
    const { accent, ...spacing } = recorded;
    const updated = accent === undefined ? record : patched(record, { accent });
    next = withRecord(next, Object.keys(spacing).length
      ? { ...updated, typography: patched(asObj(record.typography), spacing) } : updated);
  }
  return next;
}

/**
 * Typography only: theme, zoom and every other setting stay. Globally it goes back to `preset` (project
 * overrides stay); for a project it drops the project's typography, so the global one shows.
 */
export function resetTypography(settings: PreferenceSettings, scope: Scope, preset: Preset = "open"): PreferenceSettings {
  if (!isPreset(preset)) throw new PreferenceError("invalid", "Unknown preset.");
  const project = projectOf(scope);
  const record = writable(settings);
  if (project) {
    const reset = withProject(record, project, Object.fromEntries(TYPOGRAPHY_KEYS.map((k) => [k, null])));
    return reset === record ? settings : withRecord(settings, reset);
  }
  const typography = patched(asObj(record.typography), Object.fromEntries(SPACING_KEYS.map((k) => [k, null])));
  const { font, text_size } = PRESETS[preset];
  return withRecord(setPreferences(settings, "global", { font, text_size }), { ...record, preset, typography });
}

// ---- loading and saving ----

const STORED_KEYS = [...FIELD_KEYS, RECORD_KEY] as const;
/** Everything a save may contain. Nothing else in Settings is ever sent. */
export type StoredPreferences = Partial<Record<(typeof STORED_KEYS)[number], unknown>>;

/** `expected` holds the value last read for exactly the keys in `changes`. */
export interface PreferencePatch {
  expected: StoredPreferences;
  changes: StoredPreferences;
}
/** `settings` are the backend's current ones, whether or not the patch was applied. */
export interface PatchAnswer {
  applied: boolean;
  settings: PreferenceSettings;
}

export interface PreferencePort {
  /** api.settingsGet */
  read(): Promise<PreferenceSettings>;
  /**
   * The backend command that, in one step nothing else can come between, checks `expected` against the
   * current values and then changes only `changes`, or changes nothing (docs/ui131-preferences.md).
   * Leave it out while the backend has none. Never build it from settingsSet.
   */
  patch?(patch: PreferencePatch): Promise<PatchAnswer>;
}

export type LoadResult =
  | { ok: true; settings: PreferenceSettings; preferences: ResolvedPreferences }
  /** Nothing could be read. `preferences` are safe to show, but were not chosen: never save them. */
  | { ok: false; preferences: ResolvedPreferences; message: string };

export type SaveResult =
  /** `written` is false when the settings already said so. */
  | { ok: true; written: boolean; settings: PreferenceSettings }
  /**
   * unavailable: the read or write failed (a failed write may still have arrived; load again to know).
   * not_kept: the backend answered with other values. Otherwise nothing was written:
   * unsupported: this backend can't change preferences alone.
   * conflict: they kept being changed elsewhere meanwhile.
   */
  | { ok: false; reason: PreferenceErrorCode | "unavailable" | "not_kept" | "conflict"; message: string };

const ATTEMPTS = 3;

/** Order doesn't matter: the backend sorts the keys of a table. */
function same(a: unknown, b: unknown): boolean {
  if (Object.is(a, b)) return true;
  if (Array.isArray(a) && Array.isArray(b)) return a.length === b.length && a.every((v, i) => same(v, b[i]));
  if (!isObj(a) || !isObj(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every((k) => Object.hasOwn(b, k) && same(a[k], b[k]));
}

/**
 * Use one store for the whole app. Its calls run one after another, each save on freshly read settings, so
 * quick changes don't undo each other. Loading never writes. A save sends only the preferences it changes, and is
 * worked out again when they were changed elsewhere since they were read.
 */
export function createPreferenceStore(port: PreferencePort) {
  let last: Promise<unknown> = Promise.resolve();
  function queued<T>(job: () => Promise<T>): Promise<T> {
    const run = last.then(job);
    last = run.catch(() => {});
    return run;
  }
  async function read(): Promise<PreferenceSettings> {
    const s = await port.read();
    if (!isObj(s)) throw new Error("Council's settings could not be read.");
    return s;
  }
  // A save runs later. By then the caller may have changed its objects, for example to another project.
  const copyScope = (scope: Scope): Scope => (typeof scope === "object" ? { ...scope } : scope);
  const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

  const save = (change: (s: PreferenceSettings) => PreferenceSettings) =>
    queued(async (): Promise<SaveResult> => {
      try {
        let before = await read();
        for (let attempt = 0; attempt < ATTEMPTS; attempt++) {
          const wanted = change(before);
          const keys = STORED_KEYS.filter((k) => !same(own(before, k), own(wanted, k)));
          if (!keys.length) return { ok: true, written: false, settings: before };
          // The record is how a backend says it has the command.
          if (!port.patch || recordState(before) === "unsupported") {
            throw new PreferenceError("unsupported", "This version of Council can't save appearance settings safely yet.");
          }
          const only = (from: PreferenceSettings): StoredPreferences => Object.fromEntries(keys.map((k) => [k, own(from, k)]));
          const { applied, settings } = await port.patch({ expected: only(before), changes: only(wanted) });
          if (!isObj(settings)) throw new Error("Council's settings could not be read.");
          if (applied === true) {
            if (keys.every((k) => same(own(settings, k), own(wanted, k)))) return { ok: true, written: true, settings };
            return { ok: false, reason: "not_kept", message: "Council didn't keep these appearance settings." };
          }
          before = settings;
        }
        return { ok: false, reason: "conflict", message: "Appearance settings were being changed elsewhere. Try again." };
      } catch (e) {
        return { ok: false, reason: e instanceof PreferenceError ? e.code : "unavailable", message: message(e) };
      }
    });

  return {
    save,
    load: (projectId?: string | null) =>
      queued(async (): Promise<LoadResult> => {
        try {
          const settings = await read();
          return { ok: true, settings, preferences: resolvePreferences(settings, projectId) };
        } catch (e) {
          return { ok: false, preferences: resolvePreferences(null, projectId), message: message(e) };
        }
      }),
    set: (scope: Scope, patch: GlobalPatch | ProjectPatch) => {
      const [to, values] = [copyScope(scope), { ...patch }];
      return save((s) => setPreferences(s, to, values));
    },
    resetTypography: (scope: Scope, preset?: Preset) => {
      const to = copyScope(scope);
      return save((s) => resetTypography(s, to, preset));
    },
    migrate: () => save(migratePreferences),
  };
}
