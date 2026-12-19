import { describe, expect, it } from "vitest";
import { deliveryStatus } from "./delivery";

describe("worker delivery status", () => {
  const published = { commits: 3, unpushed: 0, pushed: true, uncommitted: false };

  it("requires explicit zero unpushed before claiming publication", () => {
    expect(deliveryStatus(published)?.text).toBe("all on GitHub");
    for (const pushed of [true, false]) {
      expect(deliveryStatus({ ...published, pushed, unpushed: null })).toEqual({
        text: "publication status unknown", warning: false,
      });
    }
  });

  it("distinguishes a failed lookup from an absent remote branch", () => {
    const unknown = { commits: null, unpushed: null, pushed: null, uncommitted: true };
    expect(deliveryStatus(unknown)).toEqual({
      text: "uncommitted changes, remote branch status unknown", warning: true,
    });
    expect(deliveryStatus({ ...published, pushed: null })?.text).toBe("remote branch status unknown");
    expect(deliveryStatus({ ...published, pushed: false, unpushed: 1 })?.text).toBe("1 commit not on GitHub yet");
  });

  it("keeps dirty warnings separate from unknown publication", () => {
    expect(deliveryStatus({ ...published, uncommitted: true, unpushed: null })).toEqual({
      text: "uncommitted changes, publication status unknown", warning: true,
    });
    expect(deliveryStatus({ ...published, uncommitted: true })?.text).toBe("uncommitted changes");
  });

  it("shows independently known unpublished work when the total is unknown", () => {
    expect(deliveryStatus({ ...published, commits: null, unpushed: 1 })).toEqual({
      text: "1 commit not pushed", warning: true,
    });
    expect(deliveryStatus({ ...published, commits: null })?.text).toBe("commit count unknown");
    expect(deliveryStatus({ ...published, commits: null, unpushed: null })?.text)
      .toBe("commit count and publication status unknown");
  });

  it("makes no publication claim for an empty or unavailable delivery", () => {
    expect(deliveryStatus(null)).toBeNull();
    expect(deliveryStatus({ ...published, commits: 0 })).toBeNull();
  });
});
