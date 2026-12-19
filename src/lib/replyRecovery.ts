// One queue per thread visit. Match the thread_get limit and keep only one
// batch in flight, even when more gaps arrive before a read completes.
export class ReplyRecovery {
  private pending = new Map<string, number>();
  private active = new Set<string>();
  revision = 0;

  add(id?: string) {
    if (id && !this.active.has(id)) this.pending.set(id, this.revision);
  }

  async drain(
    current: () => boolean,
    known: (id: string) => boolean,
    read: (ids: string[], revision: number) => Promise<void>,
  ) {
    if (this.active.size) return;
    while (current() && this.pending.size) {
      let revision = -1;
      for (const [id, at] of this.pending) {
        this.pending.delete(id);
        if (known(id)) continue;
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
