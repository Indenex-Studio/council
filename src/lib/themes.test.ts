import { describe, expect, it } from "vitest";
const outer = expect;
import { ACCENTS, accented, type Accent, THEMES, resolveTheme, DEFAULT_DARK, DEFAULT_LIGHT, type Tokens } from "./themes";

function lum(hex: string): number {
  const n = parseInt(hex.slice(1), 16);
  const c = [(n >> 16) & 255, (n >> 8) & 255, n & 255].map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
}
function ratio(a: string, b: string): number {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

const BACKS: (keyof Tokens)[] = ["bg", "surface", "sidebar"];
const STATUS: (keyof Tokens)[] = ["ok", "warn", "bad", "accent", "claude", "codex", "kind-design", "kind-signoff"];
const SYNTAX: (keyof Tokens)[] = ["syn-keyword", "syn-string", "syn-number", "syn-title", "syn-type", "muted", "text"];

describe("themes", () => {
  it("keeps legacy fallbacks alongside the new themes", () => {
    expect(THEMES.map((t) => [t.id, t.dark])).toEqual([["linen-cream", false], ["driftwood", true], ["navy", true], ["paper", false]]);
    expect([DEFAULT_DARK, DEFAULT_LIGHT]).toEqual(["navy", "paper"]);
  });

  for (const t of THEMES) {
    const body = 4.5;
    it(t.id + " navigation and selectable accents meet AA", () => {
      const k = t.tokens;
      expect(ratio(k["nav-active-text"], k["nav-active"])).toBeGreaterThanOrEqual(body);
      for (const back of [k["nav-bar"], k["nav-tab"]]) expect(ratio(k.text, back)).toBeGreaterThanOrEqual(body);
      for (const id of Object.keys(ACCENTS) as Accent[]) {
        const a = accented(t, id).tokens;
        for (const b of [...BACKS, "accent-text" as const]) {
          expect(ratio(a.accent, a[b]), id + " on " + b).toBeGreaterThanOrEqual(body);
        }
      }
    });
    it(`${t.id}: readable text`, () => {
      const k = t.tokens;
      const bad: string[] = [];
      const expect = (v: number, what: string) => ({
        toBeGreaterThanOrEqual: (min: number) => void (v < min && bad.push(`${what} ${v.toFixed(2)} < ${min}`)),
      });
      for (const b of BACKS) {
        expect(ratio(k.text, k[b]), `text on ${b}`).toBeGreaterThanOrEqual(10);
        expect(ratio(k.muted, k[b]), `muted on ${b}`).toBeGreaterThanOrEqual(body);
      }
      expect(ratio(k["accent-text"], k.accent), "button text").toBeGreaterThanOrEqual(body);
      for (const s of STATUS) {
        // Used as text (links, labels, danger buttons): AA on surface and bg.
        expect(ratio(k[s], k.surface), `${s} on surface`).toBeGreaterThanOrEqual(body);
        expect(ratio(k[s], k.bg), `${s} on bg`).toBeGreaterThanOrEqual(body);
      }
      for (const s of SYNTAX) expect(ratio(k[s], k["code-bg"]), `${s} on code-bg`).toBeGreaterThanOrEqual(body);
      // The border must be visible against the surface.
      expect(ratio(k.border, k.surface), "border").toBeGreaterThanOrEqual(1.15);
      outer(bad).toEqual([]);
    });
  }

  it("follows the OS between the pair, and keeps old values working", () => {
    const c = { theme: "system", theme_light: "paper", theme_dark: "navy" };
    expect(resolveTheme(c, false).id).toBe("paper");
    expect(resolveTheme(c, true).id).toBe("navy");
    expect(resolveTheme({ ...c, theme: "dark" }, false).id).toBe("navy");
    expect(resolveTheme({ ...c, theme: "light" }, true).id).toBe("paper");
    expect(resolveTheme({ ...c, theme: "navy" }, false).id).toBe("navy");
    expect(resolveTheme({ ...c, theme: "paper" }, true).id).toBe("paper");
    expect(resolveTheme({ theme: "system" }, true).id).toBe(DEFAULT_DARK);
    expect(resolveTheme({ theme: "nope" }, false).id).toBe(DEFAULT_LIGHT);
  });

  it("shows the approved theme of the same brightness for a removed one", () => {
    // One fixed theme: removed dark themes show Deep navy, removed light ones Paper, whatever the OS.
    for (const id of ["forest", "oled", "hc-dark", "neon", "obsidian", "arcade"]) {
      expect(resolveTheme({ theme: id }, false).id, id).toBe("navy");
    }
    for (const id of ["mint", "sand", "hc-light", "citrus", "snow", "mango"]) {
      expect(resolveTheme({ theme: id }, true).id, id).toBe("paper");
    }
    // Following the system with a removed pair falls back slot by slot.
    const c = { theme: "system", theme_light: "mint", theme_dark: "forest" };
    expect(resolveTheme(c, false).id).toBe("paper");
    expect(resolveTheme(c, true).id).toBe("navy");
    expect(resolveTheme({ ...c, theme: "light" }, true).id).toBe("paper");
    expect(resolveTheme({ ...c, theme: "dark" }, false).id).toBe("navy");
    // A slot never shows a theme of the wrong brightness.
    expect(resolveTheme({ theme: "system", theme_light: "navy", theme_dark: "paper" }, false).id).toBe("paper");
    expect(resolveTheme({ theme: "system", theme_light: "navy", theme_dark: "paper" }, true).id).toBe("navy");
  });
});
