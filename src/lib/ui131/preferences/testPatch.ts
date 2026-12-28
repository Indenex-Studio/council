// For tests only. Appearance is saved through the app's own port, to the preview's copy of the backend (devmock.ts).
import { vi } from "vitest";
import { api, type Settings } from "../../api.svelte";
import { appearancePort } from "../../state.svelte";
import type { StoredPreferences } from "./index";

const APPEARANCE = ["theme", "theme_light", "theme_dark", "font", "text_size", "ui_zoom", "ui_preferences"] as const;

/** Puts `wanted` in the backend, each part through the command that may change it. */
export async function startWith(wanted: Settings) {
  const now = await api.settingsGet();
  const pick = (s: Settings) => Object.fromEntries(APPEARANCE.map(k => [k, s[k]])) as StoredPreferences;
  const { settings } = await api.preferencesPatch({ expected: pick(now), changes: pick(wanted) });
  return api.settingsSet(wanted, settings as Settings);
}

/** Watches the real `appearancePort.patch`. */
export const watchPatch = () => vi.spyOn(appearancePort as Required<typeof appearancePort>, "patch");
