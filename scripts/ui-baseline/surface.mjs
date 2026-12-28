// How a person finds things in Council today. Scenarios only go through here, so a slice that moves or
// renames a control changes this file, and the reviewer sees exactly which controls moved.
// Keep roles and labels. If a scenario needs something other than these, the redesign lost it.
import { PROJECTS, projectName } from "./data.mjs";

const named = id => projectName(PROJECTS.find(p => p.id === id));

export function surface({ page }) {
  const nav = page.getByRole("navigation", { name: "Main" });
  const main = page.getByRole("main");
  /** On a phone the project list is behind the menu. */
  async function reach(button) {
    const menu = page.getByRole("button", { name: "Menu", exact: true });
    if (await menu.isVisible() && await menu.getAttribute("aria-expanded") !== "true") await menu.click();
    await button.click();
  }
  return {
    nav, main,
    composer: main.getByLabel("Message", { exact: true }),
    send: main.getByRole("button", { name: "Send", exact: true }),
    aside: page.getByRole("complementary"),
    project: id => reach(nav.getByTitle(named(id), { exact: true })),
    /** Ask, Index, Artifacts, Check setup, Settings. */
    place: label => reach(nav.getByRole("button", { name: label }).last()),
    ask: () => reach(nav.getByRole("button", { name: "Ask" })),
    index: () => reach(nav.getByRole("button", { name: "Index" })),
    /** A page of the open project. */
    section: label => reach(nav.getByRole("button", { name: label }).first()),
    newThread: () => reach(nav.getByRole("button", { name: "New thread" })),
    newProject: () => reach(nav.getByRole("button", { name: "New project" })),
    async group() {
      await reach(nav.getByRole("button", { name: "Group chats" }));
      await nav.getByTitle(/: Compare$/).click();
    },
    /** A worker of the open project, by number. */
    worker: n => reach(nav.locator("button").filter({ hasText: new RegExp(`^\\s*T${n}\\s*\\D`) }).first()),
    tab: label => main.getByRole("button", { name: label, exact: true }),
    approve: main.getByRole("button", { name: "Approve", exact: true }),
    /** Pictures that go with the next message. */
    attached: main.getByAltText("To send", { exact: true }),
    /** Shared media opened full size, told by its Close button. */
    opened: page.locator("div").filter({ has: page.getByRole("button", { name: "Close", exact: true }) }).last(),
    switcher: page.getByRole("dialog", { name: "Quick switcher" }),
  };
}

/** The first message on screen and where it sits: what a reader would say they were looking at. */
export const reading = w => w.page.evaluate(() => {
  const rows = [...document.querySelectorAll("main [data-item]")];
  let box = rows[0]?.parentElement;
  while (box && !/auto|scroll/.test(getComputedStyle(box).overflowY)) box = box.parentElement;
  if (!box) return null;
  const top = box.getBoundingClientRect().top;
  const row = rows.find(r => r.getBoundingClientRect().bottom > top + 6);
  return row && { item: row.dataset.item, offset: Math.round(row.getBoundingClientRect().top - top), end: box.scrollHeight - box.clientHeight - box.scrollTop <= 1 };
});

/** Scroll the conversation the way a mouse wheel does, and wait until it has come to rest. */
export async function wheel(w, dy) {
  const at = await w.page.evaluate(() => {
    const box = document.querySelector("main [data-item]").parentElement;
    window.__rested = new Promise(done => box.addEventListener("scrollend", done, { once: true }));
    const r = box.getBoundingClientRect();
    return [r.left + r.width / 2, r.top + r.height / 2];
  });
  await w.page.mouse.move(...at);
  await w.page.mouse.wheel(0, dy);
  await w.page.evaluate(() => window.__rested);
  await w.advance(200);
}

/** The state each worker of the open project is shown in, wherever workers are listed on screen: { list: { number: row text } }. */
export const workers = w => w.page.evaluate(() => {
  const open = document.querySelector('nav [title*="‹"].on, nav [title*="‹"][aria-current]')?.title.match(/‹p\d+›/)?.[0];
  const lists = {};
  for (const [name, root] of [["project list", document.querySelector("nav")], ["worker list", document.querySelector("aside")]]) {
    for (const b of root?.querySelectorAll("button") ?? []) {
      const text = b.innerText.replace(/\s+/g, " ").trim(), n = text.match(/^(?:[A-Z] )?T(\d+) /)?.[1];
      if (n && b.checkVisibility() && text.includes(open)) (lists[name] ??= {})[n] = text;
    }
  }
  return lists;
});

/** What a person opens each view for. One view, one thing that is gone when the view is broken or empty. */
export const shown = w => ({
  "index": /All conversations/, "ask": /Send one prompt/, "all artifacts": /No artifacts yet/, "check setup": /claude\s+test/, "settings": /Accounts/,
  "new project": /standing instructions/, "project chat": /Short answer 395 ‹p0›/, "new thread": /one worker on one task/, "board": /Todo\s+0/,
  "orchestration": w.remote ? /only works in Council on your computer/ : /Local slots in use/, "parking lot": /Side ideas/, "knowledge": /Nothing yet/, "visuals": /Section 4 ‹p0›/, "files": /No files yet/,
  "project artifacts": /This project's artifacts/, "project settings": /Project settings[^]*Short code/, "group chat": /Compare/, "worker": /Short answer 89 ‹p0›/,
  "worker changes": /No changes|changed/i, "project chat again": /Short answer 395 ‹p0›/,
});
