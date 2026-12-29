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
  expect(submit).toHaveBeenCalledExactlyOnceWith("first", ["one", "two"], expect.any(String));
  reopened.text = "second";
  reopened.pending.splice(0, 1, { id: "one", url: "reattached" });
  complete();
  expect(await sending).toBe(true);
  expect(reopened.sending).toBe(false);
  expect(reopened.text).toBe("second");
  expect(reopened.pending).toEqual([{ id: "one", url: "reattached" }]);
});

it("reuses an unacknowledged send only for identical ordered images and recipients", async () => {
  const draft = projectDraft("lost-ack");
  draft.bindImages("both");
  const previews = [{ id: "a", url: "a" }, { id: "b", url: "b" }];
  draft.pending.push(...previews);
  const failed = vi.fn(async (_text: string, ids: string[], _token: string) => {
    expect(Object.isFrozen(ids)).toBe(true);
    throw Error("lost connection");
  });
  await expect(draft.send(failed)).rejects.toThrow("lost connection");
  const reopened = projectDraft("lost-ack");
  await expect(reopened.send(failed)).rejects.toThrow("lost connection");
  expect(failed.mock.calls[1]).toEqual(failed.mock.calls[0]);
  reopened.pending.reverse();
  await expect(reopened.send(failed)).rejects.toThrow("lost connection");
  const changed = failed.mock.calls[2][2];
  expect(changed).not.toBe(failed.mock.calls[0][2]);
  const accepted = vi.fn(async () => {});
  await reopened.send(accepted);
  expect(accepted).toHaveBeenCalledWith("", ["b", "a"], changed);
  reopened.pending.push(...previews.reverse());
  const next = reopened.snapshot("").sendId;
  expect(next).not.toBe(changed);
  reopened.bindImages("lead");
  expect(reopened.pending).toHaveLength(0);
  reopened.pending.push(...previews);
  expect(reopened.snapshot("").sendId).not.toBe(next);
});

it("treats the same words as a new send when they answer another message", async () => {
  const draft = projectDraft("reply");
  draft.text = "yes";
  const failed = vi.fn(async (_text: string, _images: string[], _token: string, _replyTo?: string) => { throw Error("lost connection"); });
  draft.reply = { id: "one", from: "Coordinator", text: "Ship it?" };
  await expect(draft.send(failed)).rejects.toThrow();
  await expect(draft.send(failed)).rejects.toThrow();
  draft.reply = { id: "two", from: "Coordinator", text: "Delete it?" };
  await expect(draft.send(failed)).rejects.toThrow();
  const [first, again, other] = failed.mock.calls;
  expect(again).toEqual(first);
  expect([first[3], other[3]]).toEqual(["one", "two"]);
  expect(other[2]).not.toBe(first[2]);
  // A reply picked while the last one is on its way belongs to the next message.
  let complete!: () => void;
  const sending = draft.send(() => new Promise<void>(resolve => { complete = resolve; }));
  const next = draft.reply = { id: "three", from: "You", text: "Later" };
  complete();
  await sending;
  expect([draft.text, draft.reply]).toEqual(["", next]);
});
