// The keyed chat owns its composer. Keep only unsent text in this window
// across remounts, without retaining hidden chats or writing to disk.
export function projectDrafts(main: HTMLElement, selected: () => string | null) {
  const drafts = new Map<string, string>();
  $effect(() => {
    const id = selected();
    if (!id) return;
    const field = main.querySelector<HTMLTextAreaElement>('textarea[aria-label="Message"]');
    if (!field) return;
    const draft = drafts.get(id);
    if (draft && !field.value) {
      field.value = draft;
      // Update the composer's Svelte binding as well as the visible value.
      field.dispatchEvent(new Event("input", { bubbles: true }));
    }
    drafts.delete(id);
    return () => {
      // Read the departing node even if the next project is already mounted.
      // A successful send clears the field programmatically.
      if (field.value) drafts.set(id, field.value);
    };
  });
}
