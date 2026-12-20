// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import Settings from "../../views/Settings.svelte";
import { api, isRemote } from "../api.svelte";

vi.hoisted(() => { vi.stubEnv("DEV", false); });

it("keeps a restored Optimization tab and its command off Council Remote", async () => {
  const network = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("unexpected network"));
  localStorage.setItem("council.settingsTab", "optimization");
  const target = document.createElement("main");
  const view = mount(Settings, { target });
  try {
    flushSync();
    expect(isRemote).toBe(true);
    expect(target.querySelector("nav")?.textContent).not.toContain("Optimization");
    expect(target.querySelector('[aria-current="page"]')?.textContent).toContain("General");
    expect(target.querySelector('[aria-label="Optimization diagnostics"]')).toBeNull();
    await expect(api.optimizationSnapshot()).rejects.toContain("only works");
    expect(network).not.toHaveBeenCalled();
  } finally {
    await unmount(view);
    localStorage.removeItem("council.settingsTab");
    vi.unstubAllEnvs();
    network.mockRestore();
  }
});
