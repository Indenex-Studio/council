// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { mount, unmount } from "svelte";
import RoutingPanel from "./RoutingPanel.svelte";
import { api, isRemote } from "./api.svelte";

vi.hoisted(() => { vi.stubEnv("DEV", false); });

it("keeps coverage controls and writes off paired browsers", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("unexpected network"));
  const target = document.createElement("main");
  const panel = mount(RoutingPanel, { target, props: { settings: true } });
  try {
    expect(isRemote).toBe(true);
    expect(target.textContent).toContain("desktop app");
    expect(target.querySelector('[aria-label="Coverage account"]')).toBeNull();
    expect(target.querySelector('[aria-label="Migration project"]')).toBeNull();
    await expect(api.orchestrationMigrationPreview("project")).rejects.toContain("only works");
    await expect(api.orchestrationSubscription({ account_id: "fixture", provider: "codex",
      model: "fixture", transport: "local", action: "confirm", subscription_only: true,
      expires_at_ms: Date.now() + 60000 })).rejects.toContain("only works");
    expect(fetch).not.toHaveBeenCalled();
  } finally {
    await unmount(panel);
    vi.unstubAllEnvs();
    fetch.mockRestore();
  }
});
