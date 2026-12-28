import { expect, it } from "vitest";
import { api, type Settings } from "./api.svelte";
import { mockInvoke } from "./devmock";
import { appearance } from "./state.svelte";

it("starts with an empty appearance record and keeps the look as it was", async () => {
  expect(await api.settingsGet()).toMatchObject({ ui_preferences: {}, theme: "system", theme_light: "paper", theme_dark: "navy", font: "inter", text_size: 15, ui_zoom: 100 });
});

it("gives back the appearance record as it was saved, and nothing else changes", async () => {
  for (const ui_preferences of [
    { version: 1, preset: "open", typography: { weight: 550, line_height: 175, letter_spacing: 20, word_spacing: 100 }, projects: { p1: { theme: "navy", weight: 500 } } },
    { version: 99, motion: { level: 0.5 }, stops: [1, [2]] },
  ]) {
    const before = await api.settingsGet();
    const wanted = { ...before, ui_preferences };
    expect(await api.preferencesPatch({ expected: { ui_preferences: before.ui_preferences }, changes: { ui_preferences } })).toEqual({ applied: true, settings: wanted });
    const got = await api.settingsGet();
    expect(got).toEqual(wanted);
    // What a caller does with its copy isn't saved until it says so.
    got.ui_preferences!.version = 2;
    expect(await api.settingsGet()).toEqual(wanted);
    // Saving another setting keeps the record, also when it comes without one.
    const { ui_preferences: _, ...older } = wanted;
    const workers = before.max_workers + 1;
    await api.settingsSet({ ...older, max_workers: workers } as Settings, wanted);
    expect(await api.settingsGet()).toEqual({ ...wanted, max_workers: workers });
  }
});

it("has the app's own store save through preferences_patch", async () => {
  const before = await api.settingsGet();
  const r = await appearance.set("global", { theme: "navy", text_size: 18 });
  expect(r).toMatchObject({ ok: true, written: true });
  expect(await api.settingsGet()).toEqual({ ...before, theme: "navy", text_size: 18 });
});

// The preview has to refuse what settings_patch.rs refuses, or tests against it would prove nothing.
it("refuses other keys, outdated values and stale forms in the preview too", async () => {
  const now = await api.settingsGet();
  const patch = (expected: object, changes: object) => mockInvoke("preferences_patch", { expected, changes });
  await expect(patch({ auto_approve: now.auto_approve }, { auto_approve: "all" })).rejects.toContain("isn't an appearance setting");
  await expect(patch({}, { theme: "ink" })).rejects.toContain("exactly");
  expect(await patch({ theme: "other" }, { theme: "ink" })).toEqual({ applied: false, settings: now });
  await api.settingsSet({ ...now, auto_approve: "off" }, now);
  expect((await api.settingsSet({ ...now, user_name: "Ada" }, now)).auto_approve).toBe("off");
  await expect(api.settingsSet({ ...now, auto_approve: "all" }, now)).rejects.toContain("auto approve");
  await expect(mockInvoke("settings_set", { settings: now })).rejects.toContain("Reload");
});
