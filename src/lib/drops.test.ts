// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";

const { hear, droppedFile } = vi.hoisted(() => ({ hear: { drop: (_: { drop: number; names: string[] }) => {} }, droppedFile: vi.fn() }));
vi.mock("./api.svelte", async original => ({
  ...await original<typeof import("./api.svelte")>(),
  inTauri: true,
  onEvent: async (_: string, cb: typeof hear.drop) => { hear.drop = cb; return () => {}; },
}));
import { api } from "./api.svelte";
import { takeDrops } from "./drops";
import { imageInput } from "./images.svelte";
import { projectDraft } from "./projectDrafts.svelte";
import { projects } from "./projects.svelte";

const node = document.createElement("div");
beforeEach(() => { api.droppedFile = droppedFile; document.body.append(node); });
afterEach(() => { node.remove(); projects.error = null; droppedFile.mockReset(); });

it("hands the desktop's dropped files to what they were dropped on, and says which it couldn't read", async () => {
  const draft = projectDraft("desktop-drop");
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  takeDrops();
  const bytes = (text: string) => new TextEncoder().encode(text).buffer;
  droppedFile.mockImplementation(async (_: number, index: number) => {
    if (index === 1) throw "photos is a folder. Drop files instead";
    return bytes("the whole prompt");
  });
  try {
    // Nothing was dragged over the page, so there is nowhere to put it.
    await hear.drop({ drop: 1, names: ["prompt.txt"] });
    expect(droppedFile).not.toHaveBeenCalled();

    const over = new Event("dragover", { bubbles: true, cancelable: true });
    Object.defineProperty(over, "dataTransfer", { value: { types: ["text/uri-list", "text/html"] } }); // as WebKitGTK shows a file
    node.dispatchEvent(over);
    expect(over.defaultPrevented).toBe(true);
    await hear.drop({ drop: 2, names: ["prompt.txt", "photos"] });
    await vi.waitFor(() => expect(draft.files).toEqual([{ name: "prompt.txt", text: "the whole prompt" }]));
    expect(droppedFile).toHaveBeenCalledWith(2, 0);
    expect(projects.error).toContain("photos is a folder");
  } finally { action.destroy(); }
});
