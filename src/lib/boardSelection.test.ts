import { describe, expect, it, vi } from "vitest";
import { boardSelection, projectIssue } from "./boardSelection";
import type { Card } from "./api.svelte";

describe("board changes", () => {
  it("ignores an issue panel move after switching away and back", async () => {
    const selection = boardSelection();
    const apply = vi.fn();
    let finish!: (board: string) => void;
    const move = selection.update(() => new Promise<string>((resolve) => { finish = resolve; }), apply);
    selection.reset();
    await selection.update(async () => "second board", apply);
    selection.reset();
    finish("old response");
    await move;
    expect(apply.mock.calls).toEqual([["second board"]]);
  });

  it("discards stale errors and reports errors for the active selection", async () => {
    const selection = boardSelection();
    const rejected = () => Promise.reject(new Error("failed"));
    const old = selection.update(rejected, vi.fn());
    selection.reset();
    await expect(old).resolves.toBeUndefined();
    await expect(selection.update(rejected, vi.fn())).rejects.toThrow("failed");
  });

  it("links only the configured repository's issue to the worker", () => {
    const issue = { kind: "issue", repo: "X/H", number: 5671 } as Card;
    expect(projectIssue(issue, "x/h")).toBe(true);
    expect(projectIssue(issue, "other/H")).toBe(false);
    expect(projectIssue({ ...issue, repo: null }, "X/H")).toBe(false);
    expect(projectIssue({ ...issue, kind: "pull_request" }, "X/H")).toBe(false);
  });
});
