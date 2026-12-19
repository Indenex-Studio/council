import type { Card } from "./api.svelte";

export function projectIssue(card: Card, repo: string | null) {
  return card.kind === "issue" && !!repo && card.repo?.toLowerCase() === repo.toLowerCase();
}

// A fresh identity per selection also covers switching away and back during a request.
export function boardSelection() {
  let generation = 0;
  return {
    reset() { generation++; },
    capture() {
      const current = generation;
      return () => generation === current;
    },
    async update<T>(request: () => Promise<T>, apply: (value: T) => void) {
      const current = generation;
      try {
        const value = await request();
        if (generation === current) apply(value);
      } catch (error) {
        if (generation === current) throw error;
      }
    },
  };
}
