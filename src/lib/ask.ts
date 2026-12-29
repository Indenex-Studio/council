// "Are you sure?" for the desktop app, the browser and the phone alike. Don't use window.confirm or alert:
// in the desktop app the dialog plugin replaces them with functions that return a Promise at once, so
// `if (!confirm(…)) return` never stops anything.
import { mount, unmount } from "svelte";
import AskDialog from "./AskDialog.svelte";

export interface AskOptions {
  /** What the button that goes ahead says, such as "Delete". */
  ok: string;
  /** What the button that doesn't says. */
  cancel?: string;
  /** More about what happens, under the question. */
  detail?: string;
  /** Going ahead loses something, so the keyboard starts on Cancel. */
  danger?: boolean;
}

/**
 * True only when the user presses the `ok` button. Cancel, Escape and the phone's back button are false.
 * The app goes on behind the question, so read what it is about before the await and act on just that.
 */
export function ask(question: string, options: AskOptions): Promise<boolean> {
  const opener = document.activeElement;
  return new Promise(resolve => {
    const dialog = mount(AskDialog, { target: document.body, props: { question, ...options, answer: (yes: boolean) => {
      void unmount(dialog);
      if (opener instanceof HTMLElement && opener.isConnected) opener.focus({ preventScroll: true });
      resolve(yes);
    } } });
  });
}

/** Puts an open question back in front of a dialog that was just shown again. Returns whether there is one. */
export function raiseQuestion(): boolean {
  const dialog = document.querySelector<HTMLDialogElement>("dialog.ask[open]");
  dialog?.close();
  dialog?.showModal();
  return !!dialog;
}
