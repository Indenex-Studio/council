// @vitest-environment jsdom
import { expect, it, vi } from "vitest";
import { mount, unmount } from "svelte";
import DispatchHolds from "./DispatchHolds.svelte";
import { api, isRemote } from "./api.svelte";

vi.hoisted(() => { vi.stubEnv("DEV", false); });

it("keeps held launches and their release off paired browsers", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("unexpected network"));
  const target = document.createElement("main");
  const view = mount(DispatchHolds, { target });
  try {
    expect(isRemote).toBe(true);
    expect(target.querySelector("details")).toBeNull();
    await expect(api.orchestrationHolds(null)).rejects.toContain("only works");
    await expect(api.orchestrationHoldAcknowledge({ remote_may_continue: true, hold: { project: "p", id: "w", row: 1,
      revision: "a", attempt: 1, phase: "uncertain", worker_generation: null } })).rejects.toContain("only works");
    expect(fetch).not.toHaveBeenCalled();
  } finally {
    await unmount(view);
    vi.unstubAllEnvs();
    fetch.mockRestore();
  }
});
