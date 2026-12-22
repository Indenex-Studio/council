import { expect, test } from "vitest";
import preview from "./ArtifactPreview.svelte?raw";

// The app's self-test (SandboxSelfTest.svelte) probes its own frame, so this pins the real one to the
// same sandbox: scripts only, never allow-same-origin.
test("artifact previews run in a scripts-only sandbox", () => {
  const frames = preview.match(/<iframe\b[^>]*>/g) ?? [];
  expect(frames.length).toBeGreaterThan(0);
  for (const frame of frames) expect(frame).toMatch(/ sandbox="allow-scripts"/);
});
