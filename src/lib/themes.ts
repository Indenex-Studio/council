// Colour themes. Each theme sets every colour token on :root (see app.css for
// the token list and the fallback values used before settings load).
// Council ships two themes: Paper (light) and Deep navy (dark). Settings may
// still name a theme that was removed; resolveTheme() shows the approved
// theme of the same brightness instead.

export type ThemeGroup = "dark" | "light";

/** Every colour token, as CSS custom property names without the leading "--". */
export interface Tokens {
  bg: string;
  surface: string;
  sidebar: string;
  border: string;
  text: string;
  muted: string;
  accent: string;
  "accent-text": string;
  hover: string;
  selected: string;
  ok: string;
  warn: string;
  bad: string;
  claude: string;
  codex: string;
  "code-bg": string;
  /** Syntax highlighting in code views. */
  "syn-keyword": string;
  "syn-string": string;
  "syn-number": string;
  "syn-title": string;
  "syn-type": string;
  /** Knowledge kinds that are not already a status/backend colour. */
  "kind-design": string;
  "kind-signoff": string;
  "kind-note": string;
}

export interface Theme {
  id: string;
  name: string;
  dark: boolean;
  group: ThemeGroup;
  tokens: Tokens;
}

type Core = Pick<Tokens, "bg" | "surface" | "sidebar" | "border" | "text" | "muted" | "accent" | "accent-text" | "code-bg"> & Partial<Tokens>;

const DARK_DEFAULTS = {
  ok: "#4ade80",
  warn: "#fbbf24",
  bad: "#f87171",
  claude: "#e08a6a",
  codex: "#1fb58e",
  "syn-keyword": "#c792ea",
  "syn-string": "#a5d68a",
  "syn-number": "#f2b36f",
  "syn-title": "#7ab8f5",
  "syn-type": "#e5c07b",
  "kind-design": "#b794f6",
  "kind-signoff": "#38c9b4",
};
const LIGHT_DEFAULTS = {
  ok: "#1a7f3c",
  warn: "#9a6100",
  bad: "#c0362c",
  claude: "#ab4520",
  codex: "#07735a",
  "syn-keyword": "#9b2fae",
  "syn-string": "#336a25",
  "syn-number": "#9a5b00",
  "syn-title": "#2b62d9",
  "syn-type": "#875300",
  "kind-design": "#7c3aed",
  "kind-signoff": "#0f766e",
};

/** Hex colour plus alpha → rgba(). */
function alpha(hex: string, a: number): string {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${a})`;
}

function make(id: string, name: string, dark: boolean, group: ThemeGroup, core: Core): Theme {
  const base = dark ? DARK_DEFAULTS : LIGHT_DEFAULTS;
  const tokens: Tokens = {
    ...base,
    hover: dark ? "rgba(255, 255, 255, 0.06)" : "rgba(0, 0, 0, 0.05)",
    selected: alpha(core.accent, dark ? 0.18 : 0.12),
    "kind-note": core.muted,
    ...core,
  } as Tokens;
  return { id, name, dark, group, tokens };
}

/** The approved themes. */
export const THEMES: Theme[] = [
  make("navy", "Deep navy", true, "dark", {
    bg: "#0e1525", surface: "#151e33", sidebar: "#0a101d", border: "#28344f",
    text: "#e4e9f2", muted: "#97a3ba", accent: "#5b9cf5", "accent-text": "#0b1220", "code-bg": "#1b2640",
  }),
  make("paper", "Paper", false, "light", {
    bg: "#faf8f3", surface: "#ffffff", sidebar: "#f1eee6", border: "#e0dbcf",
    text: "#24221e", muted: "#68635a", accent: "#2a64cf", "accent-text": "#ffffff", "code-bg": "#f2efe8",
  }),
];

export const DEFAULT_LIGHT = "paper";
export const DEFAULT_DARK = "navy";

export const GROUPS: { id: ThemeGroup; label: string }[] = [
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
];

export function themeById(id: string | undefined): Theme | undefined {
  return THEMES.find((t) => t.id === id);
}

/**
 * Dark themes Council used to ship. A setting that still names one shows
 * Deep navy; any other unknown id (the removed light themes) shows Paper.
 */
const RETIRED_DARK = new Set([
  "slate-teal", "midnight", "forest", "ember", "graphite", "fjord", "dusk", "oled", "hc-dark",
  "hc-cyan", "neon", "deep-sea", "obsidian", "abyss", "cobalt", "storm", "pine", "moss", "jade",
  "spruce", "plum", "grape", "indigo", "wine", "crimson", "ash", "steel", "gunmetal", "aurora",
  "nebula", "galaxy", "eclipse", "volcanic", "lagoon", "kelp", "olive", "twilight", "raven",
  "smoke", "carbon", "tidal", "sapphire", "emerald", "ruby", "hc-amber", "hc-terminal",
  "hc-magenta", "synth-sunset", "cyber-lime", "electric", "lava", "matrix", "royal", "arcade",
]);

/** An approved theme for an id, or undefined for "system"/"light"/"dark"/"". */
function approved(id: string | undefined): Theme | undefined {
  if (!id || id === "system" || id === "light" || id === "dark") return undefined;
  return themeById(id) ?? themeById(RETIRED_DARK.has(id) ? DEFAULT_DARK : DEFAULT_LIGHT);
}

export interface ThemeChoice {
  /** "system", a theme id, or the old "light"/"dark". */
  theme: string;
  theme_light?: string;
  theme_dark?: string;
}

function systemDark(): boolean {
  return typeof matchMedia === "function" && matchMedia("(prefers-color-scheme: dark)").matches;
}

/** The theme a choice shows right now. */
export function resolveTheme(c: ThemeChoice, osDark = systemDark()): Theme {
  // Each slot of the pair keeps its brightness, whatever id it names.
  const pick = (id: string | undefined, dark: boolean) => {
    const t = themeById(id);
    return t && t.dark === dark ? t : themeById(dark ? DEFAULT_DARK : DEFAULT_LIGHT)!;
  };
  const light = pick(c.theme_light, false);
  const dark = pick(c.theme_dark, true);
  if (c.theme === "light") return light;
  if (c.theme === "dark") return dark;
  return approved(c.theme) ?? (osDark ? dark : light);
}

const CACHE_KEY = "council.themeTokens";

function setTokens(t: Theme) {
  const root = document.documentElement;
  for (const [k, v] of Object.entries(t.tokens)) root.style.setProperty(`--${k}`, v);
  root.style.colorScheme = t.dark ? "dark" : "light";
  root.dataset.theme = t.dark ? "dark" : "light";
  root.dataset.themeId = t.id;
  document.querySelector('meta[name="theme-color"]')?.setAttribute("content", t.tokens.sidebar);
}

let current: ThemeChoice | null = null;
let listening = false;

/** Applies a theme choice and keeps following the OS while it is "system". */
export function applyThemeChoice(c: ThemeChoice) {
  current = { ...c };
  const t = resolveTheme(c);
  setTokens(t);
  try {
    localStorage.setItem(CACHE_KEY, t.id);
  } catch {
    /* private window */
  }
  if (!listening && typeof matchMedia === "function") {
    listening = true;
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", () => {
      if (current) setTokens(resolveTheme(current));
    });
  }
}

/** Before settings load: show the last theme used, so the window doesn't flash. */
export function applyCachedTheme() {
  let id: string | null = null;
  try {
    id = localStorage.getItem(CACHE_KEY);
  } catch {
    /* private window */
  }
  const t = approved(id ?? undefined);
  if (t) setTokens(t);
}
