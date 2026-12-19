import { describe, expect, it } from "vitest";
import { cloudRecovery } from "./cloudRecovery";

describe("cloud recovery after migration", () => {
  const legacy = { cloud: true, session_id: null, cloud_attempt: 1, start_sha: null, start_branch: null };
  const pinned = { ...legacy, start_sha: "a".repeat(40), start_branch: "topic" };

  it("provides recovery steps without offering an impossible retry", () => {
    for (const t of [legacy, { ...pinned, start_sha: null }, { ...pinned, start_branch: null },
      { ...pinned, start_sha: "bad" }, { ...pinned, start_sha: "0".repeat(40) }]) {
      const recovery = cloudRecovery(t);
      expect(recovery?.retryAttempt).toBeNull();
      expect(recovery?.guidance).toContain("Check Codex");
      expect(recovery?.guidance).toContain("new worker");
    }
  });

  it("keeps established sessions resumable without a pin", () => {
    expect(cloudRecovery({ ...legacy, session_id: "known" })).toBeNull();
    expect(cloudRecovery({ ...legacy, cloud: false })).toBeNull();
  });

  it("offers confirmation only for a pinned, attempted launch", () => {
    expect(cloudRecovery(pinned)?.retryAttempt).toBe(1);
    expect(cloudRecovery({ ...pinned, cloud_attempt: 0 })).toBeNull();
  });
});
