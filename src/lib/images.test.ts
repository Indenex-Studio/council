// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api.svelte";
import { ImageDraft, imageInput } from "./images.svelte";

const node = document.createElement("div");
const field = document.createElement("textarea");
node.append(field);
const file = () => new File(["image"], "paste.png", { type: "image/png" });
const paste = (data: object) => {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clipboardData", { value: data });
  field.dispatchEvent(event);
  return event.defaultPrevented;
};

afterEach(() => {
  node.remove();
  vi.restoreAllMocks();
});

it("leaves text and synthetic empty pastes alone, preserves selection on mixed input and blocks partial uploads", async () => {
  const draft = new ImageDraft();
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  const save = vi.spyOn(api, "chatImageAdd").mockRejectedValue(Error("invalid image"));
  const previous = api.clipboardImage;
  const native = vi.fn();
  api.clipboardImage = native;
  try {
    document.body.append(node);
    field.focus();
    field.value = "before X after";
    field.setSelectionRange(7, 8);
    expect(paste({})).toBe(false);
    expect(paste({ getData: () => "ordinary" })).toBe(false);
    expect(native).not.toHaveBeenCalled();
    expect(paste({ files: [file()], getData: () => "caption" })).toBe(true);
    expect(field.value).toBe("before caption after");
    expect(field.selectionStart).toBe(14);
    await vi.waitFor(() => expect(draft.imageError).toContain("invalid image"));
    expect(draft.blocked).toBe(true);
    expect(save).toHaveBeenCalledTimes(1);
    expect(native).not.toHaveBeenCalled();
  } finally { action.destroy(); api.clipboardImage = previous; }
});

it("cancels a pending drop on account switch and rejects excess images before upload", async () => {
  const draft = new ImageDraft();
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  let complete!: (id: string) => void;
  const save = vi.spyOn(api, "chatImageAdd").mockReturnValue(new Promise(resolve => { complete = resolve; }));
  try {
    paste({ files: Array.from({ length: 11 }, file) });
    expect(draft.imageError).toContain("10");
    expect(save).not.toHaveBeenCalled();
    const drop = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(drop, "dataTransfer", { value: { files: [file()] } });
    node.dispatchEvent(drop);
    expect(drop.defaultPrevented).toBe(true);
    await vi.waitFor(() => expect(save).toHaveBeenCalledOnce());
    action.update({ draft, scope: "second", enabled: true });
    complete("old");
    await Promise.resolve();
    expect(draft.pending).toEqual([]);
    expect(draft.adding).toBe(0);
    expect(draft.imageError).toContain("Recipients changed");
  } finally { action.destroy(); }
});

it("uses only the preview returned by the explicit GTK paste and sends just its ID", async () => {
  const previous = api.clipboardImage;
  const url = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAADklEQVR4AWN8DQQMQAAAF/ADrvmDcqsAAAAASUVORK5CYII=";
  const read = vi.spyOn(api, "chatImageRead");
  api.clipboardImage = async () => ["shot", url];
  try {
    const draft = new ImageDraft();
    await draft.attach("clipboard");
    expect(draft.pending).toEqual([{ id: "shot", url }]);
    expect(draft.snapshot("").ids).toEqual(["shot"]);
    expect(read).not.toHaveBeenCalled();
  } finally { api.clipboardImage = previous; }
});
