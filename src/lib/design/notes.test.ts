import { expect, it } from "vitest";
import { fileName, missingFacts, notesJson, notesMarkdown, showcase } from "./notes";
import { sample } from "./sample";
import type { Entry } from "./types";

const note = (id: string, subject: string, text: string, at?: number) => ({ id, kind: "note", subject, revision: "r1", data: { text, at }, by: "Mara", created_at: 86_400_000, updated_at: 86_400_000 }) as Entry<"note">;
const info = { project: "Sample game", label: "Version 1", revision: "r1", title: (id: string) => ({ fang: "Briar fang", clip: "Fox walk" })[id] ?? id, at: new Date("2026-12-28T10:00:00Z") };

it("writes notes as Markdown, grouped by subject, that a note can't break out of", () => {
  const text = notesMarkdown([note("1", "fang", "First line\n# Not a heading"), note("2", "clip", "Tail clips", 65.4), note("3", "fang", "Second")], info);
  expect(text).toContain("# Design notes: Sample game\n\nSaved 2026-12-28 from Version 1 (r1).");
  expect(text.match(/^## .*/gm)).toEqual(["## Briar fang", "## Fox walk"]);
  expect(text).toContain("> First line\n> # Not a heading");
  expect(text).toContain("**Mara, 1970-01-02, at 1:05** (version r1)");
});
it("writes the same notes as JSON", () => {
  const data = JSON.parse(notesJson([note("2", "clip", "Tail clips", 65)], info));
  expect(data).toMatchObject({ schema: 1, revision: "r1", notes: [{ id: "2", subject: "clip", title: "Fox walk", text: "Tail clips", at: 65, by: "Mara" }] });
});
it("makes a safe file name", () => {
  expect(fileName("../My: game?", "md")).toBe("..-My-game-notes.md");
  expect(fileName("///", "json")).toBe("design-notes.json");
});
it("sums up what is missing, most common first", () => {
  const m = missingFacts(sample.records);
  expect(m.records).toBe(sample.records.filter(r => r.missing?.length).length);
  expect(m.facts[0]).toEqual({ name: "Weight", ids: ["fang", "knife"] });
});
it("opens with one picture per subject and no replaced sketch", () => {
  expect(showcase(sample, 9).map(m => m.id)).not.toContain("m-knife-a");
  expect(showcase(sample)).toHaveLength(3);
});
