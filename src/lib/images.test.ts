// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { api } from "./api.svelte";
import { ImageDraft, imageInput } from "./images.svelte";
import { projectDraft } from "./projectDrafts.svelte";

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

const drop = (target: EventTarget, files: File[], types = ["Files"]) => {
  const event = new Event("drop", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "dataTransfer", { value: { files, types } });
  target.dispatchEvent(event);
  return event.defaultPrevented;
};
const text = (name: string, body: BlobPart, type = "text/plain") => new File([body], name, { type });

it("takes dropped text files whole and says why it refuses anything else", async () => {
  const draft = projectDraft("drop-text");
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  vi.spyOn(api, "chatImageAdd").mockResolvedValue("picture");
  const refuses = async (f: File, why: string) => {
    drop(node, [f]);
    await vi.waitFor(() => expect(draft.imageError).toContain(why));
    expect(draft.blocked).toBe(true);
    draft.imageError = "";
  };
  try {
    const body = "é line\n".repeat(9000);
    expect(drop(node, [text("prompt.txt", body), file(), text("notes", "# hi", "")])).toBe(true);
    await vi.waitFor(() => expect(draft.attached).toBe(3));
    expect(draft.files).toEqual([{ name: "prompt.txt", text: body }, { name: "notes", text: "# hi" }]);
    await refuses(text("plan.pdf", new Uint8Array([0x25, 0x50, 0xff, 0xfe]), "application/pdf"), "plan.pdf isn't an image or a text file");
    await refuses(text("data.bin", "a\0b"), "data.bin isn't an image or a text file");
    await refuses(text("huge.txt", "x".repeat(200_001)), "huge.txt is too long");
    await refuses(text("none.txt", ""), "none.txt is empty");
    drop(node, []);
    expect(draft.imageError).toContain("couldn't read");
    draft.imageError = "";
    expect(drop(node, [], ["text/plain"])).toBe(false);

    // A failed send keeps the files and its token. Only an accepted one clears them.
    const submit = vi.fn().mockRejectedValueOnce(Error("offline")).mockResolvedValue(undefined);
    await expect(draft.send(submit)).rejects.toThrow("offline");
    expect(draft.files.length).toBe(2);
    expect(await draft.send(submit)).toBe(true);
    expect(submit.mock.calls[1]).toEqual(submit.mock.calls[0]);
    expect(submit.mock.calls[0][4]).toHaveLength(2);
    expect(draft.attached).toBe(0);

    action.update({ draft, enabled: false, scope: "first" });
    expect(drop(node, [text("late.txt", "x")])).toBe(true);
    expect(draft.imageError).toContain("can't take files right now");
  } finally { action.destroy(); }
});

it("leaves a dragged link to the browser", () => {
  const draft = new ImageDraft();
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  try {
    const over = new Event("dragover", { bubbles: true, cancelable: true });
    Object.defineProperty(over, "dataTransfer", { value: { types: ["text/uri-list", "text/plain"] } });
    node.dispatchEvent(over);
    expect(over.defaultPrevented).toBe(false);
    expect(drop(node, [], ["text/uri-list", "text/plain"])).toBe(false);
    expect(draft.imageError).toBe("");
  } finally { action.destroy(); }
});

it("says that the other chats take only images", async () => {
  const draft = new ImageDraft();
  const action = imageInput(node, { draft, enabled: true, scope: "first" });
  try {
    expect(drop(node, [text("prompt.txt", "hi")])).toBe(true);
    await vi.waitFor(() => expect(draft.imageError).toContain("prompt.txt isn't an image"));
    expect(draft.files).toEqual([]);
  } finally { action.destroy(); }
});
