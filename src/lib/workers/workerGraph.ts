import type { WorkItem } from "./work";

export interface TaskLink {
  task: WorkItem;
  owner?: WorkItem;
  kind: "dependency" | "waiting" | "review" | "isolated" | "unknown";
}

// One row per relationship, then one for each remaining task. Missing or
// archived endpoints get no destination, even if a thread elsewhere matches.
export function taskLinks(rows: WorkItem[], stale: boolean): TaskLink[] {
  const visible = new Map(rows.filter(t => !t.archived).map(t => [t.id, t]));
  const linked = new Set<string>();
  const links: TaskLink[] = [];
  for (const task of visible.values()) {
    const blocked = !stale && !task.conflict && !task.hold && !task.undelivered && task.status === "queued" ? new Set(task.blockers) : null;
    for (const id of new Set(task.dependencies)) {
      const owner = visible.get(id);
      const waiting = blocked?.has(id) && owner && !owner.conflict;
      links.push({ task, owner, kind: waiting ? "waiting" : "dependency" });
    }
    if (task.reviewOf) links.push({ task, owner: visible.get(task.reviewOf), kind: "review" });
  }
  for (const { task, owner } of links) {
    linked.add(task.id);
    if (owner) linked.add(owner.id);
  }
  const priority = (link: TaskLink) => link.task.cycle ? 0 : link.kind === "waiting" ? 1 : link.kind === "review" ? 2 : 3;
  links.sort((a, b) => priority(a) - priority(b));
  for (const task of visible.values()) {
    if (!linked.has(task.id)) links.push({ task, kind: task.conflict || task.dependencies == null ? "unknown" : "isolated" });
  }
  return links;
}

export const LINKS_PER_PAGE = 8;

// Bound the graph by links, not tasks. A single task may own thousands of
// dependencies. Both ends of every displayed relationship stay on its page.
export function placeLinks(page: TaskLink[], width: number) {
  const tasks = new Set<WorkItem>();
  const parents = new Map<WorkItem, WorkItem[]>();
  for (const { task, owner } of page) {
    tasks.add(task);
    if (owner) {
      tasks.add(owner);
      const group = parents.get(task) ?? [];
      group.push(owner);
      parents.set(task, group);
    }
  }

  const columns = new Map<WorkItem, number>();
  function column(task: WorkItem): number {
    const placed = columns.get(task);
    if (placed != null) return placed;
    // Stop at a back edge. The arrow returns around the outside of the graph.
    columns.set(task, -1);
    const value = Math.max(0, ...(parents.get(task) ?? []).map(parent => column(parent) + 1));
    columns.set(task, value);
    return value;
  }
  const groups: WorkItem[][] = [];
  for (const t of tasks) (groups[column(t)] ??= []).push(t);

  const count = groups.length;
  const tallest = Math.max(0, ...groups.map(group => group.length));
  const cardHeight = 88, pitch = cardHeight + 20, top = 38;
  const gap = Math.min(76, Math.max(48, (width - 40 - count * 210) / Math.max(1, count - 1)));
  const card = Math.min(210, Math.max(168, (width - 40 - gap * (count - 1)) / Math.max(1, count)));
  const nodes = new Map<WorkItem, { x: number; y: number }>();
  groups.forEach((group, col) => {
    group.sort((a, b) => Number(a.status === "done") - Number(b.status === "done") || a.number - b.number);
    group.forEach((task, index) => {
      const row = group.length === 1 ? 0.5 : index / (group.length - 1);
      nodes.set(task, { x: 20 + col * (card + gap), y: top + row * (tallest - 1) * pitch });
    });
  });
  const edges = page.flatMap(({ task, owner, kind }, index) => {
    if (!owner) return [];
    const a = nodes.get(owner)!, b = nodes.get(task)!;
    const x = a.x + card, y = a.y + cardHeight / 2, end = b.y + cardHeight / 2;
    const mid = (x + b.x) / 2;
    const path = Math.abs(b.x - x - gap) < 1
      ? `M${x} ${y} C${mid} ${y} ${mid} ${end} ${b.x} ${end}`
      : `M${x} ${y} h12 V${10 + index * 3} H${b.x - 12} V${end} h12`;
    return [{ task, owner, kind, path }];
  });
  return {
    nodes, edges, card, cardHeight,
    width: 40 + count * card + (count - 1) * gap,
    height: 2 * top + (tallest - 1) * pitch + cardHeight,
  };
}
