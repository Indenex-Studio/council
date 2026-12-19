// One queue per thread visit. Match the thread_get limit and keep only one
// batch in flight, even when more gaps arrive before a read completes.
export class ReplyRecovery {
  private pending = new Map<string, { at: number; terminal: boolean }>();
  private active = new Set<string>();
  revision = 0;
  private lastTerminal?: { turn_id?: string; status: string; error?: string | null };

  advance(terminal?: { turn_id?: string; status: string; error?: string | null }) {
    const last = this.lastTerminal;
    if (terminal && last && last.turn_id === terminal.turn_id && last.status === terminal.status &&
        last.error === terminal.error) return false;
    this.lastTerminal = terminal;
    ++this.revision;
    return true;
  }

  add(id?: string) {
    // A reconnect can happen after the current read took its snapshot.
    // Coalesce signals by ID and recheck known rows after that read merges.
    if (id && !this.pending.get(id)?.terminal) this.pending.set(id, { at: this.revision, terminal: false });
  }

  complete(id: string) {
    // A snapshot started before completion cannot disprove persistence.
    this.pending.set(id, { at: this.revision, terminal: true });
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
    const terminalReads = new Set<string>();
    while (current() && this.pending.size) {
      let revision = -1;
      for (const [id, { at, terminal }] of this.pending) {
        this.pending.delete(id);
        if (terminalReads.has(id) || known(id)) continue;
        if (terminal) terminalReads.add(id);
        else {
          const count = attempts.get(id) ?? 0;
          if (count >= 2) continue;
          attempts.set(id, count + 1);
        }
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
