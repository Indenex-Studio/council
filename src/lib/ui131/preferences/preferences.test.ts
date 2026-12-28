import { afterEach, describe, expect, it, vi } from "vitest";
import {
  BOUNDS, PRESETS, PreferenceError, createPreferenceStore, migratePreferences, recordState, resetTypography,
  resolvePreferences, setPreferences, typographyCss, type PatchAnswer, type PreferencePatch, type PreferencePort, type PreferenceSettings,
} from "./index";
import { resolveTheme } from "../../themes";

// Synthetic settings. `future_setting` stands for any field this module doesn't know.
const base = {
  theme: "system", theme_light: "paper", theme_dark: "navy", font: "inter", text_size: 15, ui_zoom: 100,
  auto_approve: "all", max_workers: 7, worker_rules: "Be kind.", devices: [{ name: "desk" }], future_setting: { a: [1, 2] },
};
type Extra = Record<string, unknown>;
type Store = ReturnType<typeof createPreferenceStore>;
const old = (x: Extra = {}) => ({ ...structuredClone(base), ...x }) as unknown as PreferenceSettings;
const legacy = (x: Extra = {}) => old({ ui_preferences: {}, ...x });
const current = (record: Extra = {}, x: Extra = {}) => old({ ui_preferences: { version: 1, preset: "classic", ...record }, ...x });

function freeze<T>(v: T): T {
  if (typeof v === "object" && v !== null) Object.values(Object.freeze(v)).forEach(freeze);
  return v;
}
/** Everything but the preferences. */
const rest = (s: PreferenceSettings) => {
  const { theme, theme_light, theme_dark, font, text_size, ui_zoom, ui_preferences, ...others } = s;
  return others;
};

/** A backend that follows docs/ui131-preferences.md. `elsewhere` is another window saving settings. */
function backend(initial: PreferenceSettings) {
  let disk = JSON.stringify(initial);
  const get = () => JSON.parse(disk) as PreferenceSettings;
  const canon = (v: unknown): string => JSON.stringify(v, (_, x) =>
    x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort(([a], [b]) => (a < b ? -1 : 1))) : x);
  const port = {
    read: vi.fn(async () => get()),
    patch: vi.fn(async (p: PreferencePatch): Promise<PatchAnswer> => {
      const { expected, changes } = JSON.parse(JSON.stringify(p)) as PreferencePatch;
      const now = get() as unknown as Extra;
      expect(Object.keys(expected).sort()).toEqual(Object.keys(changes).sort());
      for (const k of Object.keys(changes)) expect(PATCHABLE).toContain(k);
      const applied = Object.entries(expected).every(([k, v]) => canon(now[k]) === canon(v));
      if (applied) disk = JSON.stringify({ ...now, ...changes });
      return { applied, settings: get() };
    }),
  } satisfies PreferencePort;
  return { port, disk: get, elsewhere: (x: Extra) => void (disk = JSON.stringify({ ...get(), ...x })) };
}
const PATCHABLE = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "ui_preferences"];

afterEach(() => vi.restoreAllMocks());

describe("resolving", () => {
  it("shows existing installs exactly as before", () => {
    for (const s of [old(), legacy(), current()]) {
      const r = resolvePreferences(s, "p1");
      expect(r.typography).toEqual(PRESETS.classic);
      expect(r.theme).toEqual({ theme: "system", theme_light: "paper", theme_dark: "navy" });
      expect(r.ui_zoom).toBe(100);
      expect(r.issues).toEqual([]);
      expect(r.sources).toMatchObject({ font: "unrecorded", theme: "unrecorded", weight: "default" });
    }
    expect([old(), legacy(), legacy({ ui_preferences: { version: 0 } }), current()].map(recordState))
      .toEqual(["unsupported", "legacy", "legacy", "current"]);
  });

  it("keeps explicit choices, including an existing Lexend without new spacing", () => {
    const r = resolvePreferences(old({ font: "lexend", text_size: 19, theme: "dark", ui_zoom: 125 }));
    expect(r.typography).toEqual({ ...PRESETS.classic, font: "lexend", text_size: 19 });
    expect(r.theme.theme).toBe("dark");
    expect(r.ui_zoom).toBe(125);
    expect(r.sources).toMatchObject({ font: "global", text_size: "global", theme: "global", ui_zoom: "global" });
  });

  it("gives a new install the open preset, from what the backend starts it with", () => {
    const r = resolvePreferences(current({ preset: "open" }, { font: "lexend", text_size: 16 }));
    expect(r.typography).toEqual(PRESETS.open);
  });

  it("lets a project win value by value, and only in that project", () => {
    const s = freeze(current(
      { typography: { weight: 450, line_height: 180 }, projects: { p1: { font: "source", weight: 600, theme: "navy" }, p2: { theme_light: "navy" } } },
      { text_size: 18, theme: "paper" },
    ));
    const p1 = resolvePreferences(s, "p1");
    expect(p1.typography).toEqual({ ...PRESETS.classic, font: "source", text_size: 18, weight: 600, line_height: 180 });
    expect(p1.theme).toEqual({ theme: "navy", theme_light: "paper", theme_dark: "navy" });
    expect(p1.sources).toMatchObject({ font: "project", weight: "project", line_height: "global", letter_spacing: "default" });
    const p2 = resolvePreferences(s, "p2");
    expect([p2.typography.font, p2.typography.weight, p2.theme.theme, p2.theme.theme_light]).toEqual(["inter", 450, "paper", "navy"]);
    // Back and forth gives the same answers; an unknown project and no project get the global ones.
    expect(resolvePreferences(s, "p1")).toEqual(p1);
    expect(resolvePreferences(s, "gone")).toEqual(resolvePreferences(s, null));
    expect(resolvePreferences(s, "constructor")).toEqual(resolvePreferences(s));
  });

  it("leaves following the OS to resolveTheme", () => {
    const { theme } = resolvePreferences(old());
    expect([resolveTheme(theme, false).id, resolveTheme(theme, true).id]).toEqual(["paper", "navy"]);
    const pinned = resolvePreferences(current({ projects: { p: { theme: "paper" } } }), "p").theme;
    expect(resolveTheme(pinned, true).id).toBe("paper");
  });

  it("survives damaged values and says which", () => {
    const r = resolvePreferences(current(
      { preset: "huge", typography: { weight: "bold", line_height: 999, letter_spacing: NaN, word_spacing: 50.4 }, projects: { p: { font: "comic", text_size: 2, theme: "Not a theme!" } } },
      { text_size: 40, theme_dark: "", font: 3 },
    ), "p");
    expect(r.typography).toEqual({ font: "inter", text_size: 12, weight: 400, line_height: 220, letter_spacing: 0, word_spacing: 50 });
    expect(r.theme).toEqual({ theme: "system", theme_light: "paper", theme_dark: "navy" });
    expect(r.issues.map((i) => `${i.scope} ${i.field} ${i.problem}`).sort()).toEqual([
      "global font invalid", "global letter_spacing invalid", "global line_height out_of_range", "global preset invalid",
      "global text_size out_of_range", "global theme_dark invalid", "global weight invalid", "global word_spacing out_of_range",
      "project font invalid", "project text_size out_of_range", "project theme invalid",
    ]);
  });

  it("survives damaged records", () => {
    for (const record of ["x", 4, [], { version: "1" }, { version: -1 }, { version: 1.5 }]) {
      const s = old({ ui_preferences: record });
      expect(recordState(s)).toBe("invalid");
      expect(resolvePreferences(s, "p").typography).toEqual(PRESETS.classic);
    }
    const r = resolvePreferences(current({ typography: [], projects: "none" }), "p");
    expect(r.typography).toEqual(PRESETS.classic);
    expect(r.issues.map((i) => i.field)).toEqual(["typography", "projects"]);
    for (const s of [null, undefined]) expect(resolvePreferences(s).typography).toEqual(PRESETS.classic);
  });

  it("keeps a theme id it doesn't know, as the settings do", () => {
    expect(resolvePreferences(old({ theme: "driftwood" })).theme.theme).toBe("driftwood");
  });
});

describe("migrating", () => {
  it("changes nothing on screen or in other settings, once", () => {
    for (const before of [legacy({ font: "lexend", theme: "dark" }), old({ ui_preferences: { version: "1", typography: { weight: 500 } } })]) {
      freeze(before);
      const after = migratePreferences(before);
      expect(recordState(after)).toBe("current");
      const [a, b] = [resolvePreferences(after), resolvePreferences(before)];
      expect({ ...a, state: "" }).toEqual({ ...b, state: "" });
      expect(rest(after)).toEqual(rest(before));
      expect(migratePreferences(after)).toBe(after);
    }
  });

  it("leaves old backends, current and newer records alone", () => {
    for (const s of [old(), current(), current({ version: 9 })]) expect(migratePreferences(s)).toBe(s);
  });
});

describe("changing", () => {
  it("writes global values where they already live, without needing the record", () => {
    const before = freeze(old());
    const after = setPreferences(before, "global", { font: "lexend", text_size: 17, theme: "navy" });
    expect(after).toEqual({ ...before, font: "lexend", text_size: 17, theme: "navy" });
    expect(setPreferences(after, "global", { font: "lexend" })).toBe(after);
  });

  it("keeps what it doesn't know, here and in other projects", () => {
    const before = freeze(current({ later: 1, typography: { slant: 3 }, projects: { p1: { theme: "navy", glow: 2 }, p2: { weight: 500 } } }));
    let s = setPreferences(before, { project: "p1" }, { weight: 600 });
    s = setPreferences(s, "global", { word_spacing: 80 });
    expect(own(s)).toEqual({
      version: 1, preset: "classic", later: 1, typography: { slant: 3, word_spacing: 80 },
      projects: { p1: { theme: "navy", glow: 2, weight: 600 }, p2: { weight: 500 } },
    });
    expect(rest(s)).toEqual(rest(before));
  });

  it("goes back to inheriting with null and leaves no empty project behind", () => {
    const s = setPreferences(current({ typography: { weight: 500 } }), { project: "p" }, { weight: 600 });
    expect(resolvePreferences(s, "p").typography.weight).toBe(600);
    const cleared = setPreferences(s, { project: "p" }, { weight: null });
    expect(resolvePreferences(cleared, "p").typography.weight).toBe(500);
    expect(own(cleared).projects).toEqual({});
    expect(resolvePreferences(setPreferences(cleared, "global", { weight: null })).typography.weight).toBe(400);
  });

  it("handles any project id", () => {
    for (const id of ["__proto__", "constructor", "toString"]) {
      const s = setPreferences(legacy(), { project: id }, { weight: 600 });
      const back = JSON.parse(JSON.stringify(s)) as PreferenceSettings;
      expect(resolvePreferences(back, id).typography.weight, id).toBe(600);
      expect(resolvePreferences(back, "other").typography.weight, id).toBe(400);
    }
    expect(() => setPreferences(legacy(), { project: "" }, { weight: 600 })).toThrow(PreferenceError);
  });

  it("accepts each bound and refuses anything past it", () => {
    for (const [key, { min, max }] of Object.entries(BOUNDS)) {
      for (const v of [min, max]) expect(() => setPreferences(legacy(), "global", { [key]: v }), `${key} ${v}`).not.toThrow();
      for (const v of [min - 1, max + 1, min + 0.5, NaN, Infinity, String(min)]) {
        expect(() => setPreferences(legacy(), "global", { [key]: v } as never), `${key} ${v}`).toThrow(PreferenceError);
      }
    }
    for (const patch of [{ font: "comic" }, { theme: "No!" }, { font: null }, { max_workers: 1 }, { auto_approve: "off" }]) {
      expect(() => setPreferences(legacy(), "global", patch as never), JSON.stringify(patch)).toThrow(PreferenceError);
    }
    expect(() => setPreferences(legacy(), { project: "p" }, { ui_zoom: 120 } as never)).toThrow(PreferenceError);
  });

  it("matches the limits in settings.rs", async () => {
    const { readFileSync } = await vi.importActual<{ readFileSync(p: string, e: string): string }>("node:fs");
    const rs = readFileSync("src-tauri/src/settings.rs", "utf8");
    expect(rs).toContain(`(${BOUNDS.text_size.min}..=${BOUNDS.text_size.max}).contains(&self.text_size)`);
    expect(rs).toContain(`(${BOUNDS.ui_zoom.min}..=${BOUNDS.ui_zoom.max}).contains(&self.ui_zoom)`);
    for (const line of ['font: "inter".into()', "text_size: 15,", "ui_zoom: 100,", 'theme: "system".into()', 'theme_light: "paper".into()', 'theme_dark: "navy".into()']) expect(rs).toContain(line);
  });

  it("refuses to touch a newer record, but reads it", () => {
    const s = freeze(current({ version: 2, typography: { weight: 600 } }));
    expect(resolvePreferences(s)).toMatchObject({ state: "newer", typography: { weight: 600 } });
    expect(() => setPreferences(s, "global", { weight: 500 })).toThrow(expect.objectContaining({ code: "newer" }));
    expect(() => resetTypography(s, "global")).toThrow(expect.objectContaining({ code: "newer" }));
    expect(own(setPreferences(s, "global", { text_size: 18 }))).toEqual(own(s));
  });
});

describe("typography reset", () => {
  const before = freeze(current(
    { typography: { weight: 300, slant: 1 }, projects: { p: { theme: "navy", font: "plex", weight: 600 } } },
    { theme: "dark", font: "source", text_size: 20, ui_zoom: 140 },
  ));

  it("globally changes typography only", () => {
    const after = resetTypography(before, "global");
    const r = resolvePreferences(after);
    expect(r.typography).toEqual(PRESETS.open);
    expect([r.theme.theme, r.ui_zoom]).toEqual(["dark", 140]);
    expect(rest(after)).toEqual(rest(before));
    expect(own(after)).toEqual({ ...own(before), preset: "open", typography: { slant: 1 } });
    expect(resetTypography(after, "global")).toBe(after);
    expect(resolvePreferences(resetTypography(after, "global", "classic")).typography).toEqual(PRESETS.classic);
  });

  it("in a project shows the global typography and keeps the project's theme", () => {
    const after = resetTypography(before, { project: "p" });
    expect(resolvePreferences(after, "p").typography).toEqual(resolvePreferences(before).typography);
    expect(resolvePreferences(after, "p").theme.theme).toBe("navy");
    expect(resolvePreferences(after)).toEqual(resolvePreferences(before));
    const none = legacy();
    expect(resetTypography(none, { project: "p" })).toBe(none);
  });
});

describe("css values", () => {
  it("turns units into css", () => {
    expect(typographyCss(PRESETS.open)).toEqual({
      fontFamily: "'Lexend Variable', system-ui, sans-serif", fontSize: "16px", fontWeight: "550",
      lineHeight: "1.75", letterSpacing: "0.02em", wordSpacing: "0.1em",
    });
  });
  it("uses the nearest bundled weight of a font that isn't variable", () => {
    const w = (font: string, weight: number) => typographyCss({ ...PRESETS.open, font, weight }).fontWeight;
    expect([w("atkinson", 550), w("atkinson", 560), w("plex", 550), w("plex", 450)]).toEqual(["400", "700", "600", "400"]);
  });
});

describe("loading and saving", () => {
  it("never writes while reading, whatever it finds, and uses no browser storage", async () => {
    const browser = vi.fn();
    vi.stubGlobal("localStorage", new Proxy({}, { get: browser, set: browser }));
    try {
      for (const s of [old(), legacy(), current({ version: 9 }), current({ typography: { weight: 9999 } }), old({ ui_preferences: "x" })]) {
        const b = backend(s);
        const store = createPreferenceStore(b.port);
        for (const id of ["p1", "p2", null, "p1"]) expect((await store.load(id)).ok).toBe(true);
        expect(b.port.patch).not.toHaveBeenCalled();
        expect(b.disk()).toEqual(s);
      }
      expect(browser).not.toHaveBeenCalled();
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("is still there after a reload, per project", async () => {
    const b = backend(legacy());
    const store = createPreferenceStore(b.port);
    expect(await store.set({ project: "p1" }, { theme: "navy", line_height: 200 })).toMatchObject({ ok: true, written: true });
    expect(await store.set("global", { text_size: 18, weight: 500 })).toMatchObject({ ok: true, written: true });
    const again = createPreferenceStore(b.port);
    const p1 = await again.load("p1");
    expect(p1.preferences).toMatchObject({ theme: { theme: "navy" }, typography: { text_size: 18, weight: 500, line_height: 200 } });
    const p2 = await again.load("p2");
    expect(p2.preferences).toMatchObject({ theme: { theme: "system" }, typography: { text_size: 18, weight: 500, line_height: 162 } });
    expect(rest(b.disk())).toEqual(rest(legacy()));
  });

  it("writes nothing when nothing changes", async () => {
    const b = backend(current({ typography: { weight: 500 } }));
    const store = createPreferenceStore(b.port);
    expect(await store.set("global", { weight: 500, font: "inter" })).toMatchObject({ ok: true, written: false });
    expect(await store.migrate()).toMatchObject({ ok: true, written: false });
    expect(b.port.patch).not.toHaveBeenCalled();
  });

  it("doesn't lose quick changes, or a setting saved elsewhere in between", async () => {
    const b = backend(legacy());
    const store = createPreferenceStore(b.port);
    await store.load();
    b.elsewhere({ max_workers: 12 });
    await Promise.all([
      store.set("global", { weight: 500 }), store.set("global", { weight: 520 }), store.set("global", { word_spacing: 60 }),
      store.set({ project: "p" }, { font: "lexend" }),
    ]);
    expect(b.disk().max_workers).toBe(12);
    expect(own(b.disk())).toMatchObject({ typography: { weight: 520, word_spacing: 60 }, projects: { p: { font: "lexend" } } });
  });

  // The caller may reuse its objects (a scope that follows the open project, a form's patch) while a save waits.
  const two = () => current({ projects: { a: { theme: "navy", weight: 600 }, b: { theme: "paper", weight: 500 } } });

  it("resets the project it was asked for when the scope changes while waiting", async () => {
    const b = backend(two());
    const store = createPreferenceStore(b.port);
    const scope = { project: "a" };
    const pending = store.resetTypography(scope);
    scope.project = "b";
    expect(await pending).toMatchObject({ ok: true, written: true });
    expect(own(b.disk()).projects).toEqual({ a: { theme: "navy" }, b: { theme: "paper", weight: 500 } });
  });

  it("saves the scope and patch as they were when asked, also behind another save", async () => {
    const b = backend(two());
    const store = createPreferenceStore(b.port);
    let release!: () => void;
    const held = new Promise<void>((r) => (release = r));
    const apply = b.port.patch.getMockImplementation()!;
    b.port.patch.mockImplementationOnce(async (p) => (await held, apply(p)));
    const first = store.set("global", { word_spacing: 50 });
    await vi.waitFor(() => expect(b.port.patch).toHaveBeenCalled());
    const scope = { project: "a" };
    const patch: { weight?: number; line_height?: number; font?: string } = { weight: 450, line_height: 180 };
    const second = store.set(scope, patch);
    scope.project = "b";
    patch.weight = 700;
    delete patch.line_height;
    patch.font = "plex";
    const third = store.set(scope, patch);
    patch.weight = 9999;
    release();
    expect((await Promise.all([first, second, third])).map((r) => r.ok)).toEqual([true, true, true]);
    expect(own(b.disk())).toMatchObject({ typography: { word_spacing: 50 } });
    expect(own(b.disk()).projects).toEqual({
      a: { theme: "navy", weight: 450, line_height: 180 }, b: { theme: "paper", weight: 700, font: "plex" },
    });
  });

  /** Runs `then` after the store has read the settings and before its patch arrives. */
  function between(b: ReturnType<typeof backend>, then: () => void) {
    const read = b.port.read.getMockImplementation()!;
    b.port.read.mockImplementationOnce(async () => {
      const s = await read();
      then();
      return s;
    });
  }

  it("never brings back approvals or limits that were changed while it was saving", async () => {
    const saves = [
      (s: Store) => s.set("global", { font: "lexend" }), (s: Store) => s.set("global", { weight: 500 }),
      (s: Store) => s.set({ project: "p" }, { theme: "navy" }), (s: Store) => s.resetTypography("global"), (s: Store) => s.migrate(),
    ];
    for (const save of saves) {
      const b = backend(legacy({ auto_approve: "all", max_workers: 7 }));
      between(b, () => b.elsewhere({ auto_approve: "off", max_workers: 2 }));
      const r = await save(createPreferenceStore(b.port));
      expect(r).toMatchObject({ ok: true, written: true, settings: { auto_approve: "off", max_workers: 2 } });
      expect(b.disk()).toMatchObject({ auto_approve: "off", max_workers: 2 });
      expect(rest(b.disk())).toEqual(rest(legacy({ auto_approve: "off", max_workers: 2 })));
      expect(b.port.patch).toHaveBeenCalledTimes(1);
    }
  });

  it("sends only the values that change", async () => {
    const b = backend(legacy());
    await createPreferenceStore(b.port).set("global", { font: "lexend", text_size: 15 });
    expect(b.port.patch.mock.calls).toEqual([[{ expected: { font: "inter" }, changes: { font: "lexend" } }]]);
  });

  it("works a save out again when preferences were changed elsewhere, keeping both", async () => {
    const b = backend(current());
    between(b, () => b.elsewhere({ ui_preferences: { version: 1, preset: "classic", projects: { other: { weight: 600 } } }, auto_approve: "off" }));
    expect(await createPreferenceStore(b.port).set({ project: "p" }, { weight: 500 })).toMatchObject({ ok: true, written: true });
    expect(own(b.disk()).projects).toEqual({ other: { weight: 600 }, p: { weight: 500 } });
    expect(b.disk().auto_approve).toBe("off");
    // A newer Council got there first: its record stays.
    const c = backend(current());
    between(c, () => c.elsewhere({ ui_preferences: { version: 2 } }));
    expect(await createPreferenceStore(c.port).set("global", { weight: 500 })).toMatchObject({ ok: false, reason: "newer" });
    expect(own(c.disk())).toEqual({ version: 2 });
  });

  it("gives up without writing when the conflict doesn't end", async () => {
    const b = backend(legacy());
    b.port.patch.mockImplementation(async () => ({ applied: false, settings: b.disk() }));
    expect(await createPreferenceStore(b.port).set("global", { font: "lexend" })).toMatchObject({ ok: false, reason: "conflict" });
    expect(b.port.patch).toHaveBeenCalledTimes(3);
    expect(b.disk()).toEqual(legacy());
  });

  it("refuses every save, with nothing sent, unless the backend can change preferences alone", async () => {
    const noRecord = backend(old()), noCommand = backend(legacy());
    for (const [b, port] of [[noRecord, noRecord.port], [noCommand, { read: noCommand.port.read }]] as const) {
      const before = b.disk();
      const store = createPreferenceStore(port);
      for (const save of [
        store.set("global", { font: "lexend" }), store.set("global", { weight: 500 }), store.set({ project: "p" }, { font: "lexend" }),
        store.set("global", { font: "lexend", weight: 500 }), store.resetTypography("global"),
      ]) expect(await save).toMatchObject({ ok: false, reason: "unsupported" });
      expect(await store.set("global", { font: "plex", weight: 5 })).toMatchObject({ ok: false, reason: "invalid" });
      expect(await store.set("global", { font: "inter" })).toMatchObject({ ok: true, written: false });
      expect((await store.load()).ok).toBe(true);
      expect(b.port.patch).not.toHaveBeenCalled();
      expect(b.disk()).toEqual(before);
    }
  });

  it("reports settings that can't be read or written, then recovers", async () => {
    const b = backend(legacy({ font: "lexend" }));
    const store = createPreferenceStore(b.port);
    b.port.read.mockRejectedValueOnce("backend gone");
    const failed = await store.load("p");
    expect(failed).toMatchObject({ ok: false, message: "backend gone", preferences: { typography: PRESETS.classic } });
    b.port.read.mockResolvedValueOnce(null as never);
    expect((await store.load()).ok).toBe(false);
    b.port.read.mockRejectedValueOnce(new Error("backend gone"));
    expect(await store.set("global", { weight: 500 })).toMatchObject({ ok: false, reason: "unavailable" });
    expect(b.port.patch).not.toHaveBeenCalled();
    b.port.patch.mockRejectedValueOnce(new Error("disk full"));
    expect(await store.set("global", { weight: 500 })).toEqual({ ok: false, reason: "unavailable", message: "disk full" });
    expect(b.disk()).toEqual(legacy({ font: "lexend" }));
    expect(await store.set("global", { weight: 500 })).toMatchObject({ ok: true });
    expect((await store.load()).preferences.typography).toMatchObject({ font: "lexend", weight: 500 });
  });

  it("notices a backend that kept something else, but not a new key order", async () => {
    const b = backend(legacy());
    const store = createPreferenceStore(b.port);
    const apply = b.port.patch.getMockImplementation()!;
    b.port.patch.mockImplementationOnce(async (p) => {
      const { applied, settings } = await apply(p);
      return { applied, settings: { ...settings, ui_preferences: Object.fromEntries(Object.entries(own(settings)).reverse()) } };
    });
    expect((await store.set("global", { weight: 500 })).ok).toBe(true);
    b.port.patch.mockImplementationOnce(async () => ({ applied: true, settings: legacy() }));
    expect(await store.set("global", { weight: 600 })).toMatchObject({ ok: false, reason: "not_kept" });
  });
});

function own(s: PreferenceSettings): Extra {
  return s.ui_preferences as Extra;
}

it("scopes accents, preserves future fields and keeps the accent on typography reset", () => {
  const s = setPreferences(current({ future: 2 }), "global", { accent: "pine", weight: 500 });
  const local = setPreferences(s, { project: "p1" }, { accent: "rose", weight: 600 });
  const reset = resetTypography(local, { project: "p1" });
  expect(resolvePreferences(reset, "p1").accent).toBe("rose");
  expect(resolvePreferences(reset, "p2").accent).toBe("pine");
  expect(resolvePreferences(reset, "p1").typography.weight).toBe(500);
  expect(reset.ui_preferences?.future).toBe(2);
  expect(resolvePreferences(setPreferences(reset, { project: "p1" }, { accent: null }), "p1").accent).toBe("pine");
  expect(resolvePreferences(current({ accent: "unknown" })).accent).toBe("default");
  expect(() => setPreferences(current({ version: 2 }), "global", { accent: "pine" })).toThrow(PreferenceError);
});
