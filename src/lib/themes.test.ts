import { describe, expect, it } from "vitest";
const outer = expect;
import { THEMES, resolveTheme, DEFAULT_DARK, DEFAULT_LIGHT, type Tokens } from "./themes";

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
  it("has unique ids and about twenty themes", () => {
    expect(new Set(THEMES.map((t) => t.id)).size).toBe(THEMES.length);
    expect(THEMES.length).toBeGreaterThanOrEqual(20);
  });

  for (const t of THEMES) {
    const hc = t.group === "contrast";
    const body = hc ? 7 : 4.5;
    it(`${t.id}: readable text`, () => {
      const k = t.tokens;
      const bad: string[] = [];
      const expect = (v: number, what: string) => ({
        toBeGreaterThanOrEqual: (min: number) => void (v < min && bad.push(`${what} ${v.toFixed(2)} < ${min}`)),
      });
      for (const b of BACKS) {
        expect(ratio(k.text, k[b]), `text on ${b}`).toBeGreaterThanOrEqual(hc ? 7 : 10);
        expect(ratio(k.muted, k[b]), `muted on ${b}`).toBeGreaterThanOrEqual(body);
      }
      expect(ratio(k["accent-text"], k.accent), "button text").toBeGreaterThanOrEqual(body);
      for (const s of STATUS) {
        // Used as text (links, labels, danger buttons): AA on surface and bg; AAA in high contrast.
        expect(ratio(k[s], k.surface), `${s} on surface`).toBeGreaterThanOrEqual(body);
        expect(ratio(k[s], k.bg), `${s} on bg`).toBeGreaterThanOrEqual(body);
      }
      for (const s of SYNTAX) expect(ratio(k[s], k["code-bg"]), `${s} on code-bg`).toBeGreaterThanOrEqual(body);
      // The border must be visible against the surface (WCAG 1.4.11 asks 3:1 only of high contrast here).
      expect(ratio(k.border, k.surface), "border").toBeGreaterThanOrEqual(hc ? 3 : 1.15);
      outer(bad).toEqual([]);
    });
  }

  it("follows the OS between the chosen pair, and keeps old values working", () => {
    const c = { theme: "system", theme_light: "mint", theme_dark: "forest" };
    expect(resolveTheme(c, false).id).toBe("mint");
    expect(resolveTheme(c, true).id).toBe("forest");
    expect(resolveTheme({ ...c, theme: "dark" }, false).id).toBe("forest");
    expect(resolveTheme({ ...c, theme: "light" }, true).id).toBe("mint");
    expect(resolveTheme({ ...c, theme: "neon" }, false).id).toBe("neon");
    expect(resolveTheme({ theme: "system" }, true).id).toBe(DEFAULT_DARK);
    expect(resolveTheme({ theme: "nope" }, false).id).toBe(DEFAULT_LIGHT);
  });
});
