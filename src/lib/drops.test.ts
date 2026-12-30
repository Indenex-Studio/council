// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";

vi.mock("./api.svelte", async original => ({ ...await original<typeof import("./api.svelte")>(), inTauri: true }));
import { api } from "./api.svelte";
import { passOn } from "./drops";
import { imageInput } from "./images.svelte";
import { projectDraft } from "./projectDrafts.svelte";

const [chat, frame] = [document.createElement("div"), document.createElement("iframe")];
const droppedFile = vi.fn(async (_: number, index: number) => {
  if (index === 1) throw "photos is a folder. Drop files instead";
  return new TextEncoder().encode("the whole prompt").buffer as ArrayBuffer;
});
const at = vi.fn((x: number, _: number): Element => x < 500 ? chat : frame);
beforeEach(() => {
  api.droppedFile = droppedFile;
  document.elementFromPoint = at;
  document.body.append(chat, frame);
});
afterEach(() => { document.body.replaceChildren(); at.mockClear(); });

it("puts the desktop's dropped files where they were let go, and says there which it couldn't read", async () => {
  const draft = projectDraft("desktop-drop");
  const action = imageInput(chat, { draft, enabled: true, scope: "first" });
  try {
    // WebKitGTK shows a dragged file as a link. The drag passes over the chat and ends on the frame.
    const over = new Event("dragover", { bubbles: true, cancelable: true });
    Object.defineProperty(over, "dataTransfer", { value: { types: ["text/uri-list", "text/html"] } });
    chat.dispatchEvent(over);
    expect(over.defaultPrevented).toBe(true);
    await passOn({ drop: 1, names: ["prompt.txt"], links: false, at: [900, 40] }, 1);
    await new Promise(r => setTimeout(r, 50));
    expect(draft.attached + draft.adding).toBe(0);

    // At 200% the window's 900 is the page's 450.
    await passOn({ drop: 2, names: ["prompt.txt", "photos"], links: false, at: [900, 40] }, 2);
    expect(at).toHaveBeenLastCalledWith(450, 20);
    await vi.waitFor(() => expect(draft.files).toEqual([{ name: "prompt.txt", text: "the whole prompt" }]));
    expect(droppedFile).toHaveBeenLastCalledWith(2, 1);
    expect(draft.imageError).toBe("photos is a folder. Drop files instead.");

    await passOn({ drop: 3, names: [], links: true, at: [10, 10] }, 1);
    expect(draft.imageError).toContain("Copy and paste a link");
  } finally { action.destroy(); }
});
