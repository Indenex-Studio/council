import { describe, expect, it } from "vitest";
import { columns, layout } from "./dashboardLayout";
import { mockDashboard } from "./dashboardMock";

describe("dashboard layout", () => {
  const d = mockDashboard(1_000_000);
  it("puts work right of its dependencies and reviewers right of their work", () => {
    const c = columns(d.tasks);
    expect(c.get("w1")).toBe(0);
    expect(c.get("w2")).toBe(1);
    expect(c.get("w5")).toBe(2);
    expect(c.get("w7")).toBe(2); // reviews w2
    expect(c.get("w4")).toBe(0);
    expect(c.get("w8")).toBe(1);
  });
  it("survives cycles and unknown dependencies", () => {
    const [a, b] = d.tasks;
    const c = columns([{ ...a, dependencies: ["w2", "gone"] }, { ...b, dependencies: ["w1"] }]);
    expect(c.size).toBe(2);
  });
  it("draws every known edge and marks unfinished prerequisites", () => {
    const l = layout(d);
    expect(l.nodes).toHaveLength(d.tasks.length);
    expect(l.edges).toHaveLength(d.edges.length);
    expect(l.edges.find((e) => e.from === "w1" && e.to === "w2")?.waiting).toBe(false);
    expect(l.edges.find((e) => e.from === "w2" && e.to === "w5")?.waiting).toBe(true);
    expect(l.width).toBeGreaterThan(0);
  });
  it("is empty with no tasks", () => {
    expect(layout({ tasks: [], edges: [] })).toMatchObject({ nodes: [], edges: [] });
  });
});
