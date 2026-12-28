// @vitest-environment jsdom
import { createRawSnippet, flushSync, mount, unmount, type ComponentProps } from "svelte";
import { afterEach, expect, it, vi } from "vitest";
import Transport from "./Transport.svelte";
import { formatTime } from "./time";

const target = document.createElement("main");
let transport: ReturnType<typeof mount> | undefined;
const button = (name: string) => target.querySelector<HTMLButtonElement>('button[aria-label="' + name + '"]')!;

function open(extra: Partial<ComponentProps<typeof Transport>> = {}) {
  const events = { onplay: vi.fn(), onmute: vi.fn(), onseek: vi.fn(), onselect: vi.fn() };
  transport = mount(Transport, {
    target,
    props: {
      time: 4.25, duration: 12, playing: false, muted: true, notes: [], selected: null,
      disabled: false, actions: createRawSnippet(() => ({ render: () => "<span></span>" })),
      ...events, ...extra,
    },
  });
  flushSync();
  return events;
}

afterEach(async () => {
  if (transport) await unmount(transport);
  transport = undefined;
});

it("formats time without rounding seconds and milliseconds separately", () => {
  expect(formatTime(59.9999)).toBe("01:00.000");
  expect(formatTime(3723.006)).toBe("01:02:03.006");
  expect(formatTime(NaN)).not.toContain("NaN");
});

it("leaves playback to explicit input and exposes a keyboard-seekable timeline", () => {
  const events = open();
  for (const action of Object.values(events)) expect(action).not.toHaveBeenCalled();
  const slider = target.querySelector("input")!;
  expect(slider.getAttribute("aria-valuetext")).toBe("00:04.250 of 00:12.000");
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowLeft" }));
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowRight", shiftKey: true }));
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Home" }));
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "End" }));
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowLeft", ctrlKey: true }));
  slider.value = "7.003";
  slider.dispatchEvent(new Event("input", { bubbles: true }));
  expect(events.onseek.mock.calls).toEqual([[4.15], [5.25], [0], [12], [7.003]]);
  expect(events.onplay).not.toHaveBeenCalled();
  button("Play").click();
  button("Unmute").click();
  expect(events.onplay).toHaveBeenCalledTimes(1);
  expect(events.onmute).toHaveBeenCalledTimes(1);
});

it("preserves note identity and list number even on the same frame, excluding unavailable frames", () => {
  const events = open({
    selected: "two",
    notes: [
      { id: "one", time: null }, { id: "two", time: 4.25 }, { id: "three", time: 4.25 },
      { id: "end", time: 12 }, { id: "invalid", time: NaN }, { id: "old", time: 20 },
    ],
  });
  expect(target.querySelectorAll('button[aria-label^="Note "]')).toHaveLength(2);
  expect(button("Note 2 at 00:04.250").getAttribute("aria-current")).toBe("true");
  button("Note 3 at 00:04.250").click();
  expect(events.onselect).toHaveBeenCalledExactlyOnceWith("three");
  expect(events.onplay).not.toHaveBeenCalled();
});

it("does not seek, select notes, or start playback when locked", () => {
  const events = open({ disabled: true, notes: [{ id: "one", time: 0 }] });
  for (const button of target.querySelectorAll("button")) button.click();
  const slider = target.querySelector("input")!;
  expect(slider.disabled).toBe(true);
  slider.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "Home" }));
  for (const action of Object.values(events)) expect(action).not.toHaveBeenCalled();
});

it("hides the seek track for an unknown duration", () => {
  open({ duration: Infinity });
  expect(target.querySelector("input")).toBeNull();
  expect(button("Forward one second").disabled).toBe(true);
});
