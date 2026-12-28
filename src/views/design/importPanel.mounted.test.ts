// @vitest-environment jsdom
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { flushSync, mount, unmount } from "svelte";
import type { Project } from "../../lib/api.svelte";
import type { DesignState, ImportPreview } from "../../lib/design/types";
import { closeTopLayer } from "../../lib/layers";
import { sample } from "../../lib/design/sample";
import { Studio } from "../../lib/design/studio.svelte";

const mocks = vi.hoisted(() => ({ remote: false, open: vi.fn(), api: { designGet: vi.fn(), designPreview: vi.fn(), designImport: vi.fn(), designCancel: vi.fn(), designSwitch: vi.fn(), designClear: vi.fn() } }));
vi.mock("../../lib/api.svelte", () => ({ get isRemote() { return mocks.remote; }, inTauri: true, api: mocks.api, onEvent: async () => () => {} }));
vi.mock("../../lib/design/adapt", () => ({ buildSnapshot: async (_: string, revision: string, label: string) => ({ ...sample, revision, label, problems: [{ path: "odd.json", reason: "This isn't valid JSON." }] }) }));
vi.mock("@tauri-apps/plugin-dialog", () => ({ open: mocks.open }));
import ImportPanel from "./ImportPanel.svelte";

const { api } = mocks;
const target = document.createElement("main"), project = { id: "p", name: "Reedmere" } as Project;
const revision = (id: string, imported_at: number) => ({ id, label: "Version " + id, imported_at, files: 3, bytes: 2_500_000 });
const preview: ImportPreview = { revision: "c", label: "Reedmere", files: 4, bytes: 9000, added: ["new.md"], changed: ["old.md"], removed: ["gone.md"], renamed: [["a.md", "b.md"]], skipped: [{ path: "x.html", reason: "Interactive pages aren't imported." }, { path: "y.html", reason: "Interactive pages aren't imported." }], same: false };
const body = () => target.textContent!.replace(/\s+/g, " ");
const button = (name: string) => [...target.querySelectorAll("button")].find(b => b.textContent!.trim().startsWith(name))!;
const settle = async () => { for (let i = 0; i < 4; i++) await new Promise(r => setTimeout(r)); flushSync(); };
const click = async (name: string) => { button(name).click(); await settle(); };
const escape = async () => { closeTopLayer(new KeyboardEvent("keydown", { key: "Escape", cancelable: true })); await settle(); };
let state: DesignState, panel: ReturnType<typeof mount> | null, studio: Studio, closed: ReturnType<typeof vi.fn<() => void>>;
const start = async () => {
  studio = new Studio("p");
  await studio.load();
  panel = mount(ImportPanel, { target, props: { studio, project, onclose: closed } });
  await settle();
};
beforeEach(() => {
  // jsdom has the element but not the methods.
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  document.body.append(target);
  localStorage.clear();
  mocks.remote = false;
  mocks.open.mockReset().mockResolvedValue("/games/reedmere");
  closed = vi.fn<() => void>();
  state = { enabled: true, current: "b", revisions: [revision("a", 1000), revision("b", 2000)], entries: [] };
  for (const f of Object.values(api)) f.mockReset();
  api.designGet.mockImplementation(async () => state);
  api.designPreview.mockResolvedValue(preview);
  api.designCancel.mockResolvedValue(undefined);
  api.designImport.mockImplementation(async () => state = { ...state, current: "c", revisions: [...state.revisions, revision("c", 3000)] });
  api.designSwitch.mockImplementation(async (_: string, id: string) => state = { ...state, current: id });
  api.designClear.mockImplementation(async () => state = { ...state, current: null, revisions: [] });
});
afterEach(() => { if (panel) void unmount(panel); panel = null; target.remove(); });

it("shows what an import would do before it does it", async () => {
  await start();
  await click("Choose…");
  expect(api.designPreview).toHaveBeenCalledWith("p", "/games/reedmere");
  for (const text of ["What would change", "new.md", "old.md", "gone.md", "a.md → b.md", "Left out 2", "Interactive pages aren't imported."]) expect(body()).toContain(text);
  expect(api.designImport).not.toHaveBeenCalled();
  await click("Import 4 files");
  expect(api.designImport).toHaveBeenCalledWith("p", "/games/reedmere", "c");
  expect(studio.snapshot?.revision).toBe("c");
  expect(body()).toContain("Imported. This version is open now.");
  expect(body()).toContain("odd.jsonThis isn't valid JSON.");
});
it("says when nothing changed and offers no import", async () => {
  api.designPreview.mockResolvedValue({ ...preview, added: [], changed: [], removed: [], renamed: [], skipped: [], same: true });
  await start();
  await click("Choose…");
  expect(body()).toContain("Nothing changed");
  expect(button("Import")).toBeUndefined();
});
it("offers to repair the open version when Council's copies are damaged", async () => {
  await start();
  api.designPreview.mockResolvedValue({ ...preview, revision: "b", added: [], changed: [], removed: [], renamed: [], skipped: [], same: false });
  await click("Choose…");
  expect(body()).toContain("Council's copies are damaged");
  await click("Import 4 files");
  expect(api.designImport).toHaveBeenCalledWith("p", "/games/reedmere", "b");
});
it("stops an import on request, and never through Escape", async () => {
  let fail = (_: string) => {};
  api.designImport.mockImplementation(() => new Promise((_, reject) => { fail = reject; }));
  await start();
  await click("Choose…");
  await click("Import 4 files");
  await escape();
  expect(closed).not.toHaveBeenCalled();
  expect(button("Close").disabled).toBe(true);
  await click("Cancel");
  expect(api.designCancel).toHaveBeenCalledWith("p");
  fail("Cancelled");
  await settle();
  expect(body()).toContain("Nothing was changed");
  expect(target.querySelector('[role="alert"]')).toBeNull();
  expect(studio.snapshot?.revision).toBe("b");
});
it("shows a failed check and a missing picker in words", async () => {
  api.designPreview.mockRejectedValue("That folder doesn't exist.");
  await start();
  await click("Choose…");
  expect(target.querySelector('[role="alert"]')!.textContent).toBe("That folder doesn't exist.");
  mocks.open.mockRejectedValue("not allowed");
  await click("Choose…");
  expect(target.querySelector('[role="alert"]')!.textContent).toContain("Type or paste");
});
it("cancels a check that is still running when it closes", async () => {
  api.designPreview.mockReturnValue(new Promise(() => {}));
  await start();
  await click("Choose…");
  await escape();
  expect(closed).toHaveBeenCalled();
  await unmount(panel!);
  panel = null;
  expect(api.designCancel).toHaveBeenCalledWith("p");
});
it("opens an older version and lists the newest first", async () => {
  await start();
  expect([...target.querySelectorAll("ol strong")].map(x => x.textContent)).toEqual(["Version b", "Version a"]);
  await click("Open");
  expect(api.designSwitch).toHaveBeenCalledWith("p", "a");
  expect(studio.snapshot?.revision).toBe("a");
});
it("asks before removing the copies, and Escape goes back one step", async () => {
  await start();
  await click("Remove Council's copies");
  expect(body()).toContain("Your notes, decisions and the source folder stay.");
  expect(document.activeElement).toBe(button("Keep them"));
  await escape();
  expect(closed).not.toHaveBeenCalled();
  expect(button("Keep them")).toBeUndefined();
  await click("Remove Council's copies");
  await click("Remove the copies");
  expect(api.designClear).toHaveBeenCalledWith("p");
  expect(studio.snapshot).toBeNull();
});
it("explains on a paired device why it can't import, and still switches", async () => {
  mocks.remote = true;
  await start();
  expect(body()).toContain("only be imported on the computer that runs Council");
  expect(target.querySelector("input")).toBeNull();
  await click("Open");
  expect(api.designSwitch).toHaveBeenCalled();
});
