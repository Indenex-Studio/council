// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { ask } from "./ask";

const dialog = () => document.querySelector<HTMLDialogElement>("dialog.ask");
const button = (name: string) => [...dialog()!.querySelectorAll("button")].find(b => b.textContent === name)!;
const settle = () => new Promise(done => setTimeout(done, 0));
let opener: HTMLButtonElement;

beforeEach(() => {
  document.body.append(opener = document.createElement("button"));
  opener.focus();
});
afterEach(() => { opener.remove(); vi.unstubAllGlobals(); });

async function start(danger = false) {
  const answered = vi.fn();
  void ask("Delete it?", { ok: "Delete", detail: "This can't be undone.", danger }).then(answered);
  await settle();
  return answered;
}

it("waits for an answer, and only the named button is a yes", async () => {
  let answered = await start();
  expect(dialog()!.open).toBe(true);
  expect(dialog()!.textContent).toContain("This can't be undone.");
  expect(answered).not.toHaveBeenCalled();
  button("Delete").click();
  await settle();
  expect(answered).toHaveBeenCalledWith(true);
  expect(dialog()).toBeNull();

  answered = await start();
  button("Cancel").click();
  await settle();
  expect(answered).toHaveBeenCalledWith(false);
  expect(dialog()).toBeNull();
  expect(document.activeElement).toBe(opener);
});

it("takes Escape, the back button and any other close as a no, and closes nothing else", async () => {
  const behind = vi.fn();
  window.addEventListener("keydown", behind);
  for (const event of [new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }), new Event("cancel", { cancelable: true }), new Event("close")]) {
    const answered = await start();
    if (event.type === "close") dialog()!.open = false;
    (event.type === "keydown" ? document.activeElement! : dialog()!).dispatchEvent(event);
    await settle();
    expect(answered).toHaveBeenCalledExactlyOnceWith(false);
    expect(dialog()).toBeNull();
  }
  expect(behind).not.toHaveBeenCalled();
  window.removeEventListener("keydown", behind);
});

it("starts the keyboard on Cancel when going ahead loses something", async () => {
  await start(true);
  expect(document.activeElement).toBe(button("Cancel"));
  // The Enter that opened the question may still be held down.
  const held = new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true });
  document.activeElement!.dispatchEvent(held);
  expect(held.defaultPrevented).toBe(true);
  button("Cancel").click();
  await settle();
  await start();
  expect(document.activeElement).toBe(button("Delete"));
  button("Cancel").click();
  await settle();
});
