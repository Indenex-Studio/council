// One queue per thread visit. Match the thread_get limit and keep only one
// batch in flight, even when more gaps arrive before a read completes.
export class ReplyRecovery {
  private pending = new Map<string, number>();
  private active = new Set<string>();
  revision = 0;

  add(id?: string) {
    // A reconnect can happen after the current read took its snapshot.
    // Coalesce signals by ID and recheck known rows after that read merges.
    if (id) this.pending.set(id, this.revision);
  }

  async drain(
    current: () => boolean,
    known: (id: string) => boolean,
    read: (ids: string[], revision: number) => Promise<void>,
  ) {
    if (this.active.size) return;
    // Allow one follow-up per ID in this burst. A later independent
    // reconnect starts a new drain with a fresh budget.
    const attempts = new Map<string, number>();
    while (current() && this.pending.size) {
      let revision = -1;
      for (const [id, at] of this.pending) {
        this.pending.delete(id);
        const count = attempts.get(id) ?? 0;
        if (count >= 2 || known(id)) continue;
        attempts.set(id, count + 1);
        this.active.add(id);
        revision = Math.max(revision, at);
        if (this.active.size === 16) break;
      }
      if (!this.active.size) return;
      try {
        await read([...this.active], revision);
      } finally {
        this.active.clear();
      }
    }
  }
}
