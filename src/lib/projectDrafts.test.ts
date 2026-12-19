import { expect, it, vi } from "vitest";
import { projectDraft } from "./projectDrafts.svelte";

it("keeps new attachments and blocks duplicate submits across remounts", async () => {
  const draft = projectDraft("attachments");
  draft.text = "first";
  draft.pending.push({ id: "one", url: "original" }, { id: "two", url: "sent" });
  let complete!: () => void;
  const submit = vi.fn(() => new Promise<void>(resolve => { complete = resolve; }));
  const sending = draft.send(submit);
  const reopened = projectDraft("attachments");
  expect(await reopened.send(submit)).toBe(false);
  expect(submit).toHaveBeenCalledExactlyOnceWith("first", ["one", "two"]);
  reopened.text = "second";
  reopened.pending.splice(0, 1, { id: "one", url: "reattached" });
  complete();
  expect(await sending).toBe(true);
  expect(reopened.sending).toBe(false);
  expect(reopened.text).toBe("second");
  expect(reopened.pending).toEqual([{ id: "one", url: "reattached" }]);
});
