import { expect, it } from "vitest";
import { api } from "./api.svelte";

it("starts with an empty appearance record and keeps the look as it was", async () => {
  expect(await api.settingsGet()).toMatchObject({ ui_preferences: {}, theme: "system", theme_light: "paper", theme_dark: "navy", font: "inter", text_size: 15, ui_zoom: 100 });
});

it("gives back the appearance record as it was saved, and nothing else changes", async () => {
  const before = await api.settingsGet();
  for (const ui_preferences of [
    { version: 1, preset: "open", typography: { weight: 550, line_height: 175, letter_spacing: 20, word_spacing: 100 }, projects: { p1: { theme: "navy", weight: 500 } } },
    { version: 99, motion: { level: 0.5 }, stops: [1, [2]] },
  ]) {
    const sent = { ...before, ui_preferences };
    expect(await api.settingsSet(sent)).toEqual(sent);
    const got = await api.settingsGet();
    expect(got).toEqual(sent);
    // What a caller does with its copy isn't saved until it says so.
    got.ui_preferences!.version = 2;
    expect(await api.settingsGet()).toEqual(sent);
    // Saving another setting keeps the record.
    await api.settingsSet({ ...sent, max_workers: 7 });
    expect(await api.settingsGet()).toEqual({ ...sent, max_workers: 7 });
  }
  const { ui_preferences: _, ...older } = before;
  expect((await api.settingsSet(older)).ui_preferences).toEqual({});
});
