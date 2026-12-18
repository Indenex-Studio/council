// Colour themes. Each theme sets every colour token on :root (see app.css for
// the token list and the fallback values used before settings load).
// Theme ids are also listed in src-tauri/src/settings.rs (a test there checks
// the two lists agree).

export type ThemeGroup = "dark" | "light" | "contrast" | "bold";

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

export const THEMES: Theme[] = [
  // ---- dark ----
  make("navy", "Deep navy", true, "dark", {
    bg: "#0e1525", surface: "#151e33", sidebar: "#0a101d", border: "#28344f",
    text: "#e4e9f2", muted: "#97a3ba", accent: "#5b9cf5", "accent-text": "#0b1220", "code-bg": "#1b2640",
  }),
  make("slate-teal", "Slate & teal", true, "dark", {
    bg: "#1a2026", surface: "#212a31", sidebar: "#151a1f", border: "#36434d",
    text: "#e3e9ec", muted: "#98a8b1", accent: "#2dd4bf", "accent-text": "#0b1a18", "code-bg": "#28333b",
  }),
  make("midnight", "Midnight purple", true, "dark", {
    bg: "#17132a", surface: "#201a38", sidebar: "#120f21", border: "#382e59",
    text: "#ece8f7", muted: "#a89fc6", accent: "#a78bfa", "accent-text": "#160f2b", "code-bg": "#272043",
  }),
  make("forest", "Forest", true, "dark", {
    bg: "#121a16", surface: "#19241e", sidebar: "#0e1511", border: "#2d3c33",
    text: "#e2ece5", muted: "#96ab9d", accent: "#6fcf8f", "accent-text": "#0d1a12", "code-bg": "#1f2c25",
    "kind-signoff": "#5ec4e0",
  }),
  make("ember", "Charcoal & amber", true, "dark", {
    bg: "#1d1b19", surface: "#262321", sidebar: "#171514", border: "#3c3834",
    text: "#eeeae4", muted: "#a8a198", accent: "#f0a73a", "accent-text": "#1d1408", "code-bg": "#2e2a27",
  }),
  make("graphite", "Graphite", true, "dark", {
    bg: "#1b1d21", surface: "#23262b", sidebar: "#16181b", border: "#373b42",
    text: "#e6e8eb", muted: "#9ca2aa", accent: "#7aa2f7", "accent-text": "#10131a", "code-bg": "#2a2e34",
  }),
  make("fjord", "Fjord", true, "dark", {
    bg: "#232a35", surface: "#2b3340", sidebar: "#1e242e", border: "#404a5b",
    text: "#e5e9f0", muted: "#a7b1c0", accent: "#88c0d0", "accent-text": "#18202a", "code-bg": "#323b4a",
  }),
  make("dusk", "Dusk rose", true, "dark", {
    bg: "#1e1720", surface: "#281f2a", sidebar: "#18121a", border: "#413244",
    text: "#f1e7ef", muted: "#b3a2b3", accent: "#f472b6", "accent-text": "#22101b", "code-bg": "#31263a",
  }),
  make("oled", "OLED black", true, "dark", {
    bg: "#000000", surface: "#0c0c0d", sidebar: "#000000", border: "#2a2a2d",
    text: "#e8e8e8", muted: "#96969b", accent: "#4f9dff", "accent-text": "#000000", "code-bg": "#141416",
  }),

  // ---- light ----
  make("paper", "Paper", false, "light", {
    bg: "#faf8f3", surface: "#ffffff", sidebar: "#f1eee6", border: "#e0dbcf",
    text: "#24221e", muted: "#68635a", accent: "#2a64cf", "accent-text": "#ffffff", "code-bg": "#f2efe8",
  }),
  make("cool-gray", "Cool gray", false, "light", {
    bg: "#f3f5f8", surface: "#ffffff", sidebar: "#e8ecf1", border: "#d3d9e2",
    text: "#1d2430", muted: "#5a6576", accent: "#4361ee", "accent-text": "#ffffff", "code-bg": "#eceff4",
  }),
  make("mint", "Soft mint", false, "light", {
    bg: "#eff7f3", surface: "#ffffff", sidebar: "#e1efe8", border: "#c9dfd3",
    text: "#17322a", muted: "#4f665c", accent: "#0b7d60", "accent-text": "#ffffff", "code-bg": "#e7f2ec",
    "kind-signoff": "#1d6fa5",
  }),
  make("sand", "Sand", false, "light", {
    bg: "#f6f1e7", surface: "#fffdf8", sidebar: "#ece4d3", border: "#dcd1bb",
    text: "#2b261d", muted: "#6a6150", accent: "#0e7490", "accent-text": "#ffffff", "code-bg": "#f1eadb",
  }),
  make("lavender", "Lavender", false, "light", {
    bg: "#f5f3fb", surface: "#ffffff", sidebar: "#ebe6f7", border: "#dad3ee",
    text: "#241f36", muted: "#5f5777", accent: "#7c3aed", "accent-text": "#ffffff", "code-bg": "#efebf8",
    "kind-design": "#c0267a",
  }),
  make("sky", "Morning sky", false, "light", {
    bg: "#f0f6fc", surface: "#ffffff", sidebar: "#e2edf9", border: "#c8daee",
    text: "#132338", muted: "#4c627d", accent: "#0a6fd6", "accent-text": "#ffffff", "code-bg": "#e8f0f9",
  }),
  make("blush", "Blush", false, "light", {
    bg: "#fbf3f4", surface: "#ffffff", sidebar: "#f4e5e8", border: "#ead1d6",
    text: "#2e1d22", muted: "#725860", accent: "#c92a62", "accent-text": "#ffffff", "code-bg": "#f7eaed",
  }),

  // ---- high contrast (body and muted text meet WCAG AAA, 7:1) ----
  make("hc-dark", "High contrast dark", true, "contrast", {
    bg: "#000000", surface: "#0a0a0a", sidebar: "#000000", border: "#a0a0a0",
    text: "#ffffff", muted: "#d4d4d4", accent: "#ffd400", "accent-text": "#000000", "code-bg": "#161616",
    hover: "rgba(255, 255, 255, 0.14)", selected: "rgba(255, 212, 0, 0.24)",
    ok: "#5cff8a", warn: "#ffb84d", bad: "#ff7a7a", claude: "#ff9e7a", codex: "#3df0bd",
    "syn-keyword": "#e0a8ff", "syn-string": "#9dff9d", "syn-number": "#ffcc80", "syn-title": "#8fd0ff", "syn-type": "#ffe680",
    "kind-design": "#d4b0ff", "kind-signoff": "#5ff5e0", "kind-note": "#d4d4d4",
  }),
  make("hc-light", "High contrast light", false, "contrast", {
    bg: "#ffffff", surface: "#ffffff", sidebar: "#f0f0f0", border: "#3d3d3d",
    text: "#000000", muted: "#2e2e2e", accent: "#0037b3", "accent-text": "#ffffff", "code-bg": "#efefef",
    hover: "rgba(0, 0, 0, 0.09)", selected: "rgba(0, 55, 179, 0.16)",
    ok: "#00611b", warn: "#6e4300", bad: "#a3001b", claude: "#9c3514", codex: "#005a44",
    "syn-keyword": "#6a0a8a", "syn-string": "#1d5c12", "syn-number": "#6e4300", "syn-title": "#0037b3", "syn-type": "#6b3e00",
    "kind-design": "#5b1ec4", "kind-signoff": "#00585a", "kind-note": "#2e2e2e",
  }),
  make("hc-cyan", "High contrast cyan", true, "contrast", {
    bg: "#000814", surface: "#04101f", sidebar: "#000510", border: "#8fb3d1",
    text: "#ffffff", muted: "#d2deea", accent: "#00e5ff", "accent-text": "#000000", "code-bg": "#0b1a2d",
    hover: "rgba(255, 255, 255, 0.14)", selected: "rgba(0, 229, 255, 0.22)",
    ok: "#5cff8a", warn: "#ffd24d", bad: "#ff8080", claude: "#ffa585", codex: "#4dffc8",
    "syn-keyword": "#e0a8ff", "syn-string": "#9dff9d", "syn-number": "#ffcc80", "syn-title": "#7fe6ff", "syn-type": "#ffe680",
    "kind-design": "#d4b0ff", "kind-signoff": "#80ffe8", "kind-note": "#d2deea",
  }),

  // ---- bold ----
  make("neon", "Neon night", true, "bold", {
    bg: "#140f24", surface: "#1c1533", sidebar: "#0f0a1c", border: "#3d2f68",
    text: "#f5ecff", muted: "#b8a7d9", accent: "#ff3ea5", "accent-text": "#16051a", "code-bg": "#241b40",
    ok: "#3dffa8", warn: "#ffe04d", bad: "#ff6b8b", "syn-title": "#5ce1ff", "kind-signoff": "#3de8ff",
  }),
  make("deep-sea", "Deep sea", true, "bold", {
    bg: "#062a3a", surface: "#0a3648", sidebar: "#04212e", border: "#1a566f",
    text: "#e6f6fb", muted: "#9cc6d4", accent: "#ffb703", "accent-text": "#1a1200", "code-bg": "#0d4057",
    "kind-signoff": "#5eead4",
  }),
  make("citrus", "Citrus", false, "bold", {
    bg: "#fffbea", surface: "#ffffff", sidebar: "#fff0b3", border: "#ecd77f",
    text: "#222016", muted: "#5e583b", accent: "#1d4ed8", "accent-text": "#ffffff", "code-bg": "#fdf5d0",
    "kind-design": "#a21caf",
  }),
];

export const DEFAULT_LIGHT = "paper";
export const DEFAULT_DARK = "navy";

export const GROUPS: { id: ThemeGroup; label: string }[] = [
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
  { id: "contrast", label: "High contrast" },
  { id: "bold", label: "Bold" },
];

export function themeById(id: string | undefined): Theme | undefined {
  return THEMES.find((t) => t.id === id);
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
  const light = themeById(c.theme_light) ?? themeById(DEFAULT_LIGHT)!;
  const dark = themeById(c.theme_dark) ?? themeById(DEFAULT_DARK)!;
  if (c.theme === "light") return light;
  if (c.theme === "dark") return dark;
  return themeById(c.theme) ?? (osDark ? dark : light);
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
  const t = themeById(id ?? undefined);
  if (t) setTokens(t);
}
