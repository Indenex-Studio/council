// Graph walks for dependency data. All iterative: a long chain must not overflow the stack.

export type Adjacency = ReadonlyMap<string, readonly string[]>;

/** Strongly connected components, in reverse topological order (what a node points to comes first). */
export function components(ids: readonly string[], next: Adjacency): string[][] {
  const index = new Map<string, number>();
  const low = new Map<string, number>();
  const stack: string[] = [];
  const onStack = new Set<string>();
  const out: string[][] = [];
  const known = new Set(ids);
  const enter = (id: string) => {
    index.set(id, index.size);
    low.set(id, index.get(id)!);
    stack.push(id);
    onStack.add(id);
  };
  for (const start of ids) {
    if (index.has(start)) continue;
    enter(start);
    const work = [{ id: start, at: 0 }];
    while (work.length) {
      const frame = work[work.length - 1];
      const to = next.get(frame.id)?.[frame.at++];
      if (to !== undefined) {
        if (!known.has(to)) continue;
        if (!index.has(to)) {
          enter(to);
          work.push({ id: to, at: 0 });
        } else if (onStack.has(to)) {
          low.set(frame.id, Math.min(low.get(frame.id)!, index.get(to)!));
        }
        continue;
      }
      work.pop();
      const parent = work[work.length - 1];
      if (parent) low.set(parent.id, Math.min(low.get(parent.id)!, low.get(frame.id)!));
      if (low.get(frame.id) !== index.get(frame.id)) continue;
      const group: string[] = [];
      let id: string;
      do {
        id = stack.pop()!;
        onStack.delete(id);
        group.push(id);
      } while (id !== frame.id);
      out.push(group);
    }
  }
  return out;
}

/** Components that really loop: more than one node, or one that points to itself. */
export function cycles(ids: readonly string[], next: Adjacency): string[][] {
  return components(ids, next).filter(g => g.length > 1 || !!next.get(g[0])?.includes(g[0]));
}

/** Longest distance to a node that points nowhere. Everything in one loop gets the same depth. */
export function depths(ids: readonly string[], next: Adjacency): Map<string, number> {
  const depth = new Map<string, number>();
  for (const group of components(ids, next)) {
    const own = new Set(group);
    let d = 0;
    for (const id of group) {
      for (const to of next.get(id) ?? []) if (!own.has(to) && depth.has(to)) d = Math.max(d, depth.get(to)! + 1);
    }
    for (const id of group) depth.set(id, d);
  }
  return depth;
}
