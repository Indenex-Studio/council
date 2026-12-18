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

/** Hand-tuned themes. */
const TUNED: Theme[] = [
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

// ---- generated themes ----
// The rest are built from a base hue, a saturation and an accent; fit()
// then nudges every text colour until it reaches the contrast the tests ask
// for (4.5:1, or 7:1 for high contrast; body text 10:1).

function hsl(h: number, s: number, l: number): string {
  s /= 100;
  l /= 100;
  const f = (n: number) => {
    const k = (n + h / 30) % 12;
    const c = l - s * Math.min(l, 1 - l) * Math.max(-1, Math.min(k - 3, 9 - k, 1));
    return Math.round(c * 255).toString(16).padStart(2, "0");
  };
  return `#${f(0)}${f(8)}${f(4)}`;
}

function toHsl(hex: string): [number, number, number] {
  const n = parseInt(hex.slice(1), 16);
  const r = ((n >> 16) & 255) / 255, g = ((n >> 8) & 255) / 255, b = (n & 255) / 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b), l = (max + min) / 2;
  if (max === min) return [0, 0, l * 100];
  const d = max - min;
  const s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
  const h = max === r ? (g - b) / d + (g < b ? 6 : 0) : max === g ? (b - r) / d + 2 : (r - g) / d + 4;
  return [h * 60, s * 100, l * 100];
}

function luminance(hex: string): number {
  const n = parseInt(hex.slice(1), 16);
  const c = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}

export function contrast(a: string, b: string): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

/** Lightens (on dark themes) or darkens `hex` until it reaches `min` against every background. */
function fit(hex: string, backs: string[], min: number, lighten: boolean): string {
  let [h, s, l] = toHsl(hex);
  let out = hex;
  for (let i = 0; i < 200 && backs.some((b) => contrast(out, b) < min); i++) {
    l = Math.max(0, Math.min(100, l + (lighten ? 0.5 : -0.5)));
    out = hsl(h, s, l);
    if (l === 0 || l === 100) break;
  }
  return out;
}

/** [id, name, base hue, base saturation (0–100), accent] */
type Spec = [string, string, number, number, string];

function gen(group: ThemeGroup, dark: boolean, [id, name, h, s, accent]: Spec): Theme {
  const hc = group === "contrast";
  const bold = group === "bold";
  const body = hc ? 7 : 4.5;
  let k: Core & Partial<Tokens>;
  if (hc && dark) {
    k = {
      bg: "#000000", surface: hsl(h, s, 4), sidebar: "#000000", border: hsl(h, s * 0.6, 62),
      text: "#ffffff", muted: hsl(h, s * 0.3, 85), accent, "accent-text": "#000000", "code-bg": hsl(h, s, 9),
    };
  } else if (hc) {
    k = {
      bg: "#ffffff", surface: "#ffffff", sidebar: hsl(h, s, 94), border: hsl(h, s * 0.6, 25),
      text: "#000000", muted: hsl(h, s * 0.3, 18), accent, "accent-text": "#ffffff", "code-bg": hsl(h, s, 94),
    };
  } else if (dark) {
    const b = bold ? 2 : 0;
    k = {
      bg: hsl(h, s, 9 + b), surface: hsl(h, s, 13 + b), sidebar: hsl(h, s, 7 + b), border: hsl(h, s * 0.7, 24 + b),
      text: hsl(h, Math.min(s, 25), 92), muted: hsl(h, Math.min(s, 18), 68), accent, "accent-text": hsl(h, s, 9 + b), "code-bg": hsl(h, s, 16 + b),
    };
  } else {
    const b = bold ? 3 : 0;
    k = {
      bg: hsl(h, s, 97 - b), surface: hsl(h, s, 99.5), sidebar: hsl(h, s, 93 - b * 1.5), border: hsl(h, s * 0.6, 84 - b),
      text: hsl(h, Math.min(s, 30), 14), muted: hsl(h, Math.min(s, 15), 38), accent, "accent-text": "#ffffff", "code-bg": hsl(h, s, 94 - b),
    };
  }
  if (hc) {
    k.hover = dark ? "rgba(255, 255, 255, 0.14)" : "rgba(0, 0, 0, 0.09)";
    k.selected = alpha(accent, dark ? 0.24 : 0.16);
  }
  const t = make(id, name, dark, group, k).tokens;
  const backs = [t.bg, t.surface, t.sidebar, t["code-bg"]];
  t.text = fit(t.text, backs, hc ? 7 : 10, dark);
  t.muted = fit(t.muted, backs, body, dark);
  t.accent = fit(t.accent, [t.bg, t.surface, t["accent-text"]], body, dark);
  t.selected = alpha(t.accent, hc ? (dark ? 0.24 : 0.16) : dark ? 0.18 : 0.12);
  t["kind-note"] = t.muted;
  t.border = fit(t.border, [t.surface], hc ? 3 : 1.3, dark);
  for (const key of ["ok", "warn", "bad", "claude", "codex", "kind-design", "kind-signoff"] as const) t[key] = fit(t[key], [t.bg, t.surface], body, dark);
  for (const key of ["syn-keyword", "syn-string", "syn-number", "syn-title", "syn-type"] as const) t[key] = fit(t[key], [t["code-bg"]], body, dark);
  return { id, name, dark, group, tokens: t };
}

const MORE_DARK: Spec[] = [
  ["obsidian", "Obsidian", 260, 8, "#9d8cff"],
  ["abyss", "Abyss", 220, 45, "#38bdf8"],
  ["cobalt", "Cobalt", 215, 55, "#60a5fa"],
  ["storm", "Storm", 210, 15, "#7dd3fc"],
  ["pine", "Pine", 150, 30, "#34d399"],
  ["moss", "Moss", 90, 20, "#a3c45a"],
  ["jade", "Jade", 165, 35, "#2dd4a8"],
  ["spruce", "Spruce", 180, 30, "#67e8f9"],
  ["plum", "Plum", 300, 25, "#e879f9"],
  ["grape", "Grape", 275, 35, "#c084fc"],
  ["indigo", "Indigo night", 240, 40, "#818cf8"],
  ["wine", "Wine", 345, 30, "#fb7185"],
  ["crimson", "Crimson", 355, 25, "#f43f5e"],
  ["ash", "Ash", 0, 0, "#22d3ee"],
  ["steel", "Steel", 210, 10, "#f59e0b"],
  ["gunmetal", "Gunmetal", 200, 12, "#4ade80"],
  ["aurora", "Aurora", 200, 40, "#5ef2b0"],
  ["nebula", "Nebula", 265, 45, "#f0abfc"],
  ["galaxy", "Galaxy", 245, 50, "#facc15"],
  ["eclipse", "Eclipse", 230, 20, "#fb923c"],
  ["volcanic", "Volcanic", 10, 15, "#ff6b4a"],
  ["lagoon", "Lagoon", 190, 50, "#22d3ee"],
  ["kelp", "Kelp", 140, 25, "#bef264"],
  ["olive", "Olive night", 70, 20, "#d9f99d"],
  ["twilight", "Twilight", 250, 30, "#f9a8d4"],
  ["raven", "Raven", 230, 10, "#a78bfa"],
  ["smoke", "Smoke", 30, 5, "#38bdf8"],
  ["carbon", "Carbon", 0, 0, "#10b981"],
  ["tidal", "Tidal", 205, 35, "#fbbf24"],
  ["sapphire", "Sapphire", 225, 60, "#7aa7ff"],
  ["emerald", "Emerald night", 155, 40, "#10e0a0"],
  ["ruby", "Ruby night", 340, 35, "#ff5c8a"],
];

const MORE_LIGHT: Spec[] = [
  ["snow", "Snow", 210, 10, "#2563eb"],
  ["linen", "Linen", 40, 30, "#0f766e"],
  ["ivory", "Ivory", 50, 40, "#7c3aed"],
  ["cream", "Cream", 45, 50, "#be123c"],
  ["cloud", "Cloud", 220, 20, "#0891b2"],
  ["mist", "Mist", 190, 20, "#0d9488"],
  ["fog", "Fog", 0, 0, "#4f46e5"],
  ["pebble", "Pebble", 30, 8, "#0369a1"],
  ["peach", "Peach", 25, 70, "#db2777"],
  ["apricot", "Apricot", 35, 80, "#0e7490"],
  ["lemon", "Lemon", 55, 80, "#4338ca"],
  ["pistachio", "Pistachio", 90, 40, "#15803d"],
  ["sage", "Sage", 120, 15, "#047857"],
  ["seafoam", "Seafoam", 165, 40, "#0f766e"],
  ["aqua", "Aqua", 185, 50, "#0369a1"],
  ["powder", "Powder blue", 205, 55, "#1d4ed8"],
  ["periwinkle", "Periwinkle", 230, 50, "#4f46e5"],
  ["lilac", "Lilac", 270, 45, "#9333ea"],
  ["orchid", "Orchid", 295, 40, "#a21caf"],
  ["rose", "Rose", 350, 50, "#e11d48"],
  ["coral", "Coral", 10, 60, "#dc2626"],
  ["blossom", "Cherry blossom", 340, 60, "#be185d"],
  ["parchment", "Parchment", 42, 35, "#1e40af"],
  ["oat", "Oat", 38, 20, "#4f46e5"],
  ["porcelain", "Porcelain", 200, 15, "#9d174d"],
  ["chalk", "Chalk", 0, 0, "#16a34a"],
  ["glacier", "Glacier", 195, 45, "#0e7490"],
  ["honey", "Honey", 45, 70, "#1e3a8a"],
  ["meadow", "Meadow", 100, 35, "#166534"],
];

const MORE_CONTRAST: [Spec, boolean][] = [
  [["hc-amber", "High contrast amber", 40, 0, "#ffb000"], true],
  [["hc-terminal", "High contrast terminal", 130, 40, "#00ff66"], true],
  [["hc-magenta", "High contrast magenta", 300, 30, "#ff66ff"], true],
  [["hc-paper", "High contrast paper", 40, 30, "#9f0000"], false],
  [["hc-navy", "High contrast navy", 225, 40, "#001f7a"], false],
];

const MORE_BOLD: [Spec, boolean][] = [
  [["synth-sunset", "Synth sunset", 320, 45, "#ff9e3d"], true],
  [["cyber-lime", "Cyber lime", 250, 30, "#c6ff00"], true],
  [["electric", "Electric", 230, 70, "#00e5ff"], true],
  [["lava", "Lava", 5, 40, "#ffb020"], true],
  [["matrix", "Matrix", 130, 40, "#39ff14"], true],
  [["royal", "Royal", 255, 60, "#ffd700"], true],
  [["arcade", "Arcade", 280, 60, "#00f0ff"], true],
  [["tropical", "Tropical", 170, 60, "#e11d48"], false],
  [["bubblegum", "Bubblegum", 330, 80, "#7e22ce"], false],
  [["sunrise", "Sunrise", 200, 70, "#ea580c"], false],
  [["flamingo", "Flamingo", 345, 70, "#0f766e"], false],
  [["mango", "Mango", 40, 90, "#9d174d"], false],
];

export const THEMES: Theme[] = [
  ...TUNED,
  ...MORE_DARK.map((x) => gen("dark", true, x)),
  ...MORE_LIGHT.map((x) => gen("light", false, x)),
  ...MORE_CONTRAST.map(([x, dark]) => gen("contrast", dark, x)),
  ...MORE_BOLD.map(([x, dark]) => gen("bold", dark, x)),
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
