/** Chat boxes: Enter sends (Ctrl/Cmd+Enter too); Shift+Enter is a new line. Not while an input method
 * is composing a character (Enter there picks the candidate). */
export function isSend(e: KeyboardEvent): boolean {
  return e.key === "Enter" && !e.shiftKey && !e.altKey && !e.isComposing && e.keyCode !== 229;
}
