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
