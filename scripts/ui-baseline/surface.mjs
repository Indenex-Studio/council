// How a person finds things in Council today. Scenarios only go through here, so a slice that moves or
// renames a control changes this file, and the reviewer sees exactly which controls moved.
// Keep roles and labels. If a scenario needs something other than these, the redesign lost it.
import { PROJECTS, projectName } from "./data.mjs";

const named = id => projectName(PROJECTS.find(p => p.id === id));

export function surface({ page }) {
  // By element and not by role: while it is put away on a phone, no role finds it.
  const nav = page.locator('nav[aria-label="Main"]');
  const main = page.getByRole("main");
  const tabs = page.getByRole("navigation", { name: "Workspace" });
  const picker = page.locator("header details");
  /** On a phone the rail with threads is behind the Council button. */
  async function reach(button) {
    const menu = page.getByRole("button", { name: /^Threads( and settings)?$/ });
    if (await menu.getAttribute("aria-expanded") !== "true") await menu.click();
    await button.click();
  }
  /** The project list drops down from the header. An open rail doesn't cover it. */
  async function pick(button) {
    if (await picker.getAttribute("open") === null) await picker.locator("summary").click();
    await button.click();
  }
  /** Pages under the header: the category whose menu has them, and their name there. */
  const TABS = { Orchestration: ["Work", "Operations"], "Parking lot": ["Library", "Parking lot"], Visuals: ["Library", "Studio"], Artifacts: ["Library", "Artifacts"],
    Board: ["Work", "Board"], Files: ["Library", "Files"], Knowledge: ["Library", "Knowledge"] };
  /** Production has every page as a tab of its own, and the rest at the foot of the rail. */
  const flat = async () => !await cog.count();
  async function tabbed([category, label]) {
    if (await flat()) return ["Artifacts", "Board", "Files", "Knowledge"].includes(label) ? reach(nav.locator(".shortcuts").getByRole("button", { name: label }))
      : tabs.getByRole("button", { name: label }).click();
    await tabs.getByRole("button", { name: new RegExp(`^${category}`) }).click();
    await tabs.locator(".menu").getByRole("button", { name: label }).click();
  }
  const cog = page.getByRole("banner").getByRole("button", { name: "Settings", exact: true });
  return {
    nav, main,
    composer: main.getByLabel("Message", { exact: true }),
    send: main.getByRole("button", { name: "Send", exact: true }),
    aside: page.getByRole("complementary"),
    project: id => pick(picker.getByRole("button", { name: named(id), exact: true })),
    /** Artifacts, Check setup, Settings. */
    async place(label) {
      if (await flat()) return reach(nav.locator(".footer").getByRole("button", { name: label, exact: true }));
      if (label === "Settings") return cog.click();
      // An account in the Usage menu opens its status in Settings.
      if (label === "Check setup") {
        await tabs.getByRole("button", { name: /^Usage/ }).click();
        return tabs.locator(".acct").first().click();
      }
      await tabbed(TABS.Artifacts);
      // With a project open this is the project's list first.
      const all = main.getByRole("button", { name: "All artifacts", exact: true });
      if (await all.count()) await all.click();
    },
    ask: () => reach(nav.getByRole("button", { name: "Ask" })),
    index: () => reach(nav.getByRole("button", { name: "Index" })),
    /** A page of the open project: a tab under the header, or a shortcut in the rail. */
    section: label => label in TABS ? tabbed(TABS[label])
      : reach(nav.getByRole("button", { name: label === "Settings" ? "Project settings" : label })),
    newThread: () => reach(nav.getByRole("button", { name: "New thread" })),
    newProject: () => pick(picker.getByRole("button", { name: "New project" })),
    async group() {
      await reach(nav.getByRole("button", { name: "Group chats" }));
      await nav.getByTitle(/: Compare$/).click();
    },
    /** A worker of the open project, by number. */
    async worker(n) {
      const row = nav.getByTitle(new RegExp(`^T${n} `));
      // Its section of the feature list may be folded away.
      for (const name of ["Recently done", "Not on the board", "Older"]) {
        const fold = nav.locator('button.grp[aria-expanded="false"]').filter({ hasText: name });
        if (!await row.count() && await fold.count()) await reach(fold);
      }
      await reach(row);
    },
    tab: label => main.getByRole("button", { name: label, exact: true }),
    approve: main.getByRole("button", { name: "Approve", exact: true }),
    /** Pictures that go with the next message. */
    attached: main.getByAltText("To send", { exact: true }),
    /** Shared media opened full size, and the button that closes it. */
    opened: page.getByRole("dialog", { name: "Visual Studio" }),
    shut: page.getByRole("button", { name: "Close Visual Studio" }),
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

/** How each list words a worker's state. */
const SAYS = {
  "project list": { queued: "Queued", working: "Working", idle: "Idle", done: "Done", failed: "Failed", stopped: "Stopped", waiting_for_you: "Waiting for you", usage_limit: "Usage limit" },
  "worker list": { queued: "Queued", working: "Running", idle: "Turn finished", done: "Done", failed: "Failed", stopped: "Stopped", waiting_for_you: "Needs you", usage_limit: "Usage limit" },
};
export const says = (list, row, status) => !!row?.includes(SAYS[list][status]);

/** The state each worker of the open project is shown in, wherever workers are listed: { list: { number: row text } }.
 *  Behind a menu on a phone, and on the desktop's right a page at a time. The menu is closed again, and the first page shown. */
export async function workers(w) {
  const lists = {}, read = async () => {
    for (const [name, rows] of Object.entries(await w.page.evaluate(() => {
      const open = document.querySelector("header summary").title.match(/‹p\d+›/)?.[0], lists = {};
      for (const [name, root] of [["project list", document.querySelector('nav[aria-label="Main"]')], ["worker list", document.querySelector('aside[aria-label="Activity"]')]]) {
        for (const b of root?.querySelectorAll("button") ?? []) {
          const text = b.innerText.replace(/\s+/g, " ").trim(), n = text.match(/^T(\d+) /)?.[1];
          // On a phone the rail that is put away has no area on the screen.
          if (n && b.checkVisibility({ visibilityProperty: true }) && text.includes(open)) (lists[name] ??= {})[n] = text;
        }
      }
      return lists;
    }))) Object.assign(lists[name] ??= {}, rows);
  };
  const menu = w.page.getByRole("button", { name: /^Threads( and settings)?$/ });
  const away = await menu.getAttribute("aria-expanded") !== "true";
  if (away) {
    await menu.click();
    // It slides in by the browser's clock, not the page's.
    await w.nav.getByRole("button").first().waitFor();
    await w.settle();
  }
  // What isn't running is folded away on the right, and has pages of its own.
  const fold = w.aside.getByRole("button", { name: /Not running/, expanded: false });
  if (await fold.count()) { await fold.click(); await w.settle(); }
  const turn = async (to, part) => {
    const page = w.aside.getByRole("button", { name: `${to} ${part} page` });
    if (!await page.count() || !await page.isEnabled()) return false;
    await page.click();
    await w.settle();
    return true;
  };
  for (const part of ["active", "waiting"]) {
    while (await turn("Previous", part));
    await read();
    while (await turn("Next", part)) await read();
    while (await turn("Previous", part));
  }
  // The rail covers the button that opened it. Beside it, anywhere closes it.
  if (away) await w.page.getByRole("button", { name: "Close threads" }).click({ position: { x: w.page.viewportSize().width - 10, y: 300 } });
  await w.settle();
  return lists;
}

/** Turn the pages of the worker list, with the finished ones unfolded, until this one is there. */
export async function listed(w, n) {
  const row = w.aside.getByText(`T${n}`, { exact: true });
  for (const name of [/Not running/, /Finished/]) {
    const fold = w.aside.getByRole("button", { name, expanded: false });
    if (await fold.count()) await fold.click();
  }
  for (const part of ["active", "waiting", "finished"]) {
    const next = w.aside.getByRole("button", { name: `Next ${part} page` });
    while (!await row.count() && await next.count() && await next.isEnabled()) {
      await next.click();
      await w.settle();
    }
  }
  return row;
}

/** What a person opens each view for. One view, one thing that is gone when the view is broken or empty. */
export const shown = w => ({
  "index": /All conversations/, "ask": /Send one prompt/, "all artifacts": /No artifacts yet/, "check setup": /claude\s+test/, "settings": /Accounts/,
  "new project": /standing instructions/, "project chat": /Short answer 395 ‹p0›/, "new thread": /one worker on one task/, "board": /Todo\s+0/,
  "orchestration": w.remote ? /Monitor[^]*Section 1 ‹p0›/ : /Local slots[^]*Work queue/, "parking lot": /Side ideas/, "knowledge": /Nothing yet/, "visuals": /Section 4 ‹p0›/, "files": /No files yet/,
  "project artifacts": /This project's artifacts/, "project settings": /Project settings[^]*Short code/, "group chat": /Compare/, "worker": /Short answer 89 ‹p0›/,
  "worker changes": /No changes|changed/i, "project chat again": /Short answer 395 ‹p0›/,
});
