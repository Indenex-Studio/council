import { describe, expect, it } from "vitest";
import type { Decision, Visual } from "../../api.svelte";
import { canSeek, comparable, key, revision, sameTarget, status } from "./media";

const v = { id: "new", project_id: "garden", thread_id: "thread", created_at: 3, mime: "image/png" } as Visual;
const sha = "a".repeat(40);
const card = { project_id: "garden", images: [v.id], signoff_sha: sha, signoff_for: "thread", answer: null } as Decision;

describe("Visual Studio references", () => {
  it("compares different records of one project and media type", () => {
    const b = { ...v, id: "b" };
    expect(comparable(v, b)).toBe(true);
    expect(comparable(v, v)).toBe(false);
    expect(comparable(v, { ...b, project_id: "another" })).toBe(false);
    expect(comparable(v, { ...b, mime: "video/mp4" })).toBe(false);
    expect(comparable(v, { ...b, mime: "image/svg+xml" })).toBe(false);
    expect(comparable({ ...v, mime: "model/fbx" }, { ...b, mime: "model/fbx" })).toBe(false);
  });

  it("distinguishes an unavailable list, missing file record, unsupported type and replaced media", () => {
    const ref = revision(v);
    expect(status(ref, null, [])).toBe("unknown");
    expect(status(ref, [{ ...v, project_id: "elsewhere" }], [])).toBe("missing");
    expect(status(ref, [{ ...v, created_at: 77 }], [])).toBe("stale");
    expect(status(ref, [{ ...v, mime: "video/mp4" }], [])).toBe("stale");
    const bad = { ...v, mime: "text/html" };
    expect(status(revision(bad), [bad], [])).toBe("unsupported");
    expect(status(ref, [{ ...v, id: "another", created_at: 8 }, v], [])).toBe("current");
  });

  it("keeps gallery and decision notes separate and revalidates the exact sign-off", () => {
    const ref = revision(v, sha);
    expect(key(ref)).not.toEqual(key(revision(v)));
    expect(status(ref, [v], [card])).toBe("current");
    for (const change of [{ images: ["old"] }, { answer: "Changes" }, { project_id: "x" }, { signoff_sha: sha.slice(0, 7) }, { concept_only: true }])
      expect(status(ref, [v], [{ ...card, ...change }])).toBe("stale");
    const sized = { ...ref, width: 800, height: 450 };
    expect(sameTarget(sized, { ...sized, width: 810 })).toBe(false);
  });

  it("does not silently clamp notes to the end of a shorter revision", () => {
    expect(canSeek(1.125, 2)).toBe(true);
    for (const n of [NaN, -1, 2, 3, Infinity]) expect(canSeek(n, 2)).toBe(false);
  });
});
