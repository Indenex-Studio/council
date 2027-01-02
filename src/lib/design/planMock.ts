// The Plan board for `npm run dev`: an invented game whose cards move by themselves, so the board can be tried. Never part of the app.
import type { Lane, NewCard, Part, PartChange, Plan, PlanCard, Recent } from "./plan";

const now = Date.now(), min = 60_000, repo = "https://github.com/example/sample-game/";
const PART: Record<number, string> = { 41: "economy", 40: "marsh", 38: "ferryman", 39: "fishing", 36: "heron", 35: "bees", 33: "economy", 31: "crafting", 29: "marsh" };
const part = (id: string, parent: string | null, kind: Part["kind"], title: string, summary: string): Part => ({ id, parent, kind, title, summary, by: "Coordinator", updated_at: now - 200 * min });
const card = (number: number, lane: Lane, title: string, category: PlanCard["category"], tags: string[], reason: string, age: number, more: Partial<PlanCard> = {}): PlanCard => ({
  id: "PVTI_" + number, number, title, url: `${repo}issues/${number}`, kind: "issue", open: lane !== "done", lane,
  column: { planned: "Todo", progress: "In Progress", testing: "Testing", done: "Done" }[lane], reason, category, tags, assignees: [], workers: [], waiting: null, part: PART[number] ?? null, updated_at: now - age * min, ...more,
});
const worker = (number: number, title: string, stage: string, pr: number | null = null) => ({ id: "t" + number, number, title, stage, pr_url: pr ? `${repo}pull/${pr}` : null });
let plan: Plan = {
  auto: true, problem: null, board: { title: "Sample game", url: "https://github.com/orgs/example/projects/1", repo: "example/sample-game" },
  columns: ["Todo", "In Progress", "Testing", "Done"], lanes: { planned: "Todo", progress: "In Progress", testing: "Testing", done: "Done" },
  cards: [
    card(41, "planned", "Night market with travelling traders", "Design", ["economy", "world"], "Added when you asked for it", 6),
    card(40, "planned", "Rain sounds under trees and roofs", "Audio", ["weather"], "T3 waits for other work", 25, { workers: [worker(3, "Record rain layers", "blocked")] }),
    card(42, "progress", "A river the player can live from", "Design", ["fishing", "economy"], "1 of 4 cards in it is completed", 2),
    card(43, "done", "Fish that move with the seasons", "Programming", ["fishing"], "Pull request 55 was merged", 90, { under: 42, workers: [worker(9, "Seasonal fish", "done", 55)] }),
    card(44, "testing", "Smoke and salt the catch", "Programming", ["crafting"], "T10's work is being reviewed", 20, { under: 42, workers: [worker(10, "Smoking racks", "in_review", 56)] }),
    card(45, "planned", "Sell fish at the stalls", "Programming", ["economy"], "Planned by the coordinator", 95, { under: 42 }),
    card(38, "planned", "Rewrite the ferryman's greeting", "Writing", ["quest"], "", 300),
    card(39, "progress", "Fishing with a hand line", "Programming", ["fishing", "gathering"], "T1 is working on it", 3, { under: 42, workers: [worker(1, "Hand line fishing", "running")] }),
    card(36, "progress", "Heron animations", "Art", ["animals"], "T4 needs your answer", 42, { workers: [worker(4, "Heron walk and flight", "needs_you")] }),
    card(35, "testing", "Bees leave the hive at dawn", "Programming", ["animals", "farming"], "T5's work is being reviewed", 12, { workers: [worker(5, "Hive schedule", "in_review", 52)] }),
    card(33, "testing", "Stall prices jump after loading", "Bug", ["economy"], "The review passed. Pull request 51 isn't merged yet", 55, { workers: [worker(6, "Fix stall prices", "verified", 51)] }),
    card(31, "done", "Reed baskets hold ten items", "Programming", ["crafting"], "Pull request 49 was merged", 180, { workers: [worker(7, "Basket size", "done", 49)] }),
    card(29, "done", "What the marsh is about", "Design", ["world"], "T8 finished it. There was no code to merge", 1500, { workers: [worker(8, "Marsh concept", "done")] }),
  ],
  docs: [
    { id: "a5", title: "Hand line fishing", version: 3, author: "T1 Hand line fishing", updated_at: now - 9 * min, cards: [39], behind: null, part: "fishing" },
    { id: "a6", title: "Crafting: baskets and bags", version: 2, author: "Coordinator", updated_at: now - 1600 * min, cards: [31], behind: 31, part: "crafting" },
    { id: "a7", title: "The marsh", version: 1, author: "T8 Marsh concept", updated_at: now - 1500 * min, cards: [29], behind: null, part: "marsh" },
  ],
  parts: [
    part("world", null, "World", "Phase 1: The reed country", "Where the game takes place: slow water, small islands and few roads."),
    part("marsh", "world", "World", "The marsh", "The first hour of the game. Wet, quiet and easy to get lost in."),
    part("heron", "marsh", "Character", "Herons", "They stand still until the player comes close, and show where fish are."),
    part("systems", null, "System", "Phase 2: Living off the land", "What the player does all day to eat, build and trade."),
    part("fishing", "systems", "System", "Fishing", "The first food that takes skill."),
    part("bees", "systems", "System", "Bees and honey", "A slow farm that needs flowers nearby."),
    part("crafting", "systems", "System", "Crafting", "Reed, bone and wood become tools and bags."),
    part("economy", "systems", "System", "Markets and prices", "Prices follow what players bring, not a fixed list."),
    part("story", null, "Chapter", "Phase 3: The ferry", "The player earns a place on the ferry, and learns who runs the river."),
    part("ferryman", "story", "Character", "The ferryman", "Speaks little. Knows everyone."),
  ],
  log: [
    { id: 5, number: 41, title: "Night market with travelling traders", text: "Added to Planned, tagged Design, economy and world", why: "You asked for it", by: "Coordinator", at: now - 6 * min },
    { id: 4, number: 35, title: "Bees leave the hive at dawn", text: "In progress → Testing", why: "T5's work is being reviewed", by: "Council", at: now - 12 * min },
    { id: 3, number: 36, title: "Heron animations", text: "Planned → In progress", why: "T4 started", by: "Council", at: now - 70 * min },
    { id: 2, number: 31, title: "Reed baskets hold ten items", text: "Testing → Completed", why: "Pull request 49 was merged", by: "Council", at: now - 180 * min },
    { id: 1, number: 38, title: "Rewrite the ferryman's greeting", text: "In progress → Planned", why: "", by: "You", at: now - 300 * min },
  ],
  fetched_at: now,
};
/** Every version of each doc. */
const planDocs: Record<string, string[]> = {
  a5: ["# Hand line fishing\n\nA first way to fish.", "# Hand line fishing\n\nA first way to fish, before the rod.", `# Hand line fishing

**For the player:** the first way to catch fish, before anyone can afford a rod.

## How it works
1. Stand at the water with a line in hand.
2. Throw, then wait for the float to dip.
3. Pull within a second and a half.

## Numbers
| What | Value | Where it comes from |
|---|---|---|
| Time to a bite | 4 to 9 seconds | Guess, to be tested |
| Chance of a big fish | 1 in 20 | Guess, to be tested |

## Still open
- Does rain make fish bite faster?`],
  a6: ["# Crafting: baskets and bags\n\nBaskets hold six items.", "# Crafting: baskets and bags\n\nBaskets hold **six** items. Bags hold twelve and need leather."],
  a7: ["# The marsh\n\nA slow, wet place where the first hour of the game happens."],
};

const say = (number: number | null, title: string, text: string, why: string, by: string) => { plan = { ...plan, log: [{ id: Date.now() + Math.random(), number, title, text, why, by, at: Date.now() }, ...plan.log] }; };
const names: Record<Lane, string> = { planned: "Planned", progress: "In progress", testing: "Testing", done: "Completed" };
const columns: Record<Lane, string> = { planned: "Todo", progress: "In Progress", testing: "Testing", done: "Done" };
function put(id: string, part: Partial<PlanCard>) { plan = { ...plan, cards: plan.cards.map(c => c.id === id ? { ...c, ...part, updated_at: Date.now() } : c) }; }
function step(id: string, lane: Lane, reason: string, part: Partial<PlanCard> = {}) {
  const c = plan.cards.find(x => x.id === id);
  if (!c || !plan.auto) return;
  say(c.number, c.title, `${names[c.lane ?? "planned"]} → ${names[lane]}`, reason, "Council");
  put(id, { lane, column: columns[lane], reason, ...part });
}
let next = 60, nextWorker = 11;
/** What a request goes through, at a pace that can be watched. */
function play(id: string, title: string, changed: () => void) {
  const n = nextWorker++, pr = 40 + n, w = (stage: string, has = false) => ({ workers: [worker(n, title, stage, has ? pr : null)] });
  const at = (seconds: number, run: () => void) => setTimeout(() => { run(); changed(); }, seconds * 1000);
  at(3, () => {
    const c = plan.cards.find(x => x.id === id);
    if (c && !c.category) { put(id, { category: "Programming", tags: [...c.tags, "new"], part: "systems" }); say(c.number, title, "Tagged Programming and new, filed under Living off the land", "Sorted by the coordinator", "Coordinator"); }
  });
  at(6, () => {
    const doc = "d" + n;
    planDocs[doc] = [`# ${title}\n\n**For the player:** to be written with you.\n\n## Still open\n- What should it cost?`];
    plan = { ...plan, docs: [{ id: doc, title, version: 1, author: "Coordinator", updated_at: Date.now(), cards: [plan.cards.find(x => x.id === id)?.number ?? 0], behind: null, part: "systems" }, ...plan.docs] };
  });
  at(9, () => step(id, "progress", `T${n} is working on it`, w("running")));
  at(18, () => step(id, "testing", `T${n}'s work is being reviewed`, w("in_review", true)));
  at(27, () => step(id, "done", `Pull request ${pr} was merged`, { ...w("done", true), open: false }));
}
/** The cards that changed in that time, as if each worker had pushed once. */
function recent(minutes: number): Recent {
  const until = Date.now(), since = until - minutes * min;
  const items = plan.cards.filter(c => c.updated_at >= since && c.workers.length).map(c => {
    const pr = c.workers.find(w => w.pr_url)?.pr_url;
    return { card: c.id, thread: null, number: c.number, title: c.title, at: c.updated_at,
      worked: { at: c.updated_at, workers: c.workers.map(w => w.number), said: SAID[c.number ?? 0] ?? "" },
      completed: c.lane === "done" ? { at: c.updated_at, why: c.reason } : null,
      pushed: pr ? { at: c.updated_at, times: 1 + (c.number ?? 0) % 3, merged: c.lane === "done" ? Number(pr.split("/").at(-1)) : null } : null };
  }).sort((a, b) => b.at - a.at);
  const unfinished = [["Tune how long the float stays down", 498, 6], ["Cloud recovery test", 503, 9]].map(([title, n, days]) => ({
    card: null, thread: "t" + n, number: null, title: String(title), at: until - Number(days) * 1440 * min,
    worked: { at: until - Number(days) * 1440 * min, workers: [Number(n)], said: "Running the long test again." }, completed: null, pushed: null }));
  return { since, until, items, unfinished, problem: null };
}
const SUMMARY = `Fishing works for the first time: the float dips and the line can break. One question about the herons waits for you.

**Needs you**
- Should herons fly off when the player runs, or only when they come close? Their animations wait for your answer. (#36)

**Finished**
- Reed baskets hold ten items, and old saves keep what is in them. (#31)

**Still being worked on**
- Bees leave at first light and come back before the rain. The change is being reviewed. (#35)
- Stall prices no longer jump after loading. It is checked and waits to be merged. (#33)
- Fishing with a hand line can be tried, and is still being tuned. (#39)
- Recording rain sounds waits for other work. (#40)`;
const SAID: Record<number, string> = { 39: "The float dips now, and the line breaks when you pull too early.", 36: "Should herons fly off when the player runs, or only when they come close?", 35: "Bees leave at first light and are back before the rain.", 33: "Prices are saved with the day they belong to, so loading no longer rolls them again.", 31: "Reed baskets hold ten items, and old saves keep what is in them." };
export async function mockPlan(cmd: string, a: Record<string, unknown>, changed: () => void): Promise<unknown> {
  switch (cmd) {
    case "design_plan": return plan;
    case "design_plan_summary": {
      await new Promise(done => setTimeout(done, 1500));
      const r = recent(Number(a.minutes));
      return { text: SUMMARY, account: "Claude", since: r.since, until: r.until, cards: r.items.length, left_out: 0, problem: null };
    }
    case "design_plan_recent": return recent(Number(a.minutes));
    case "design_plan_set": plan = { ...plan, auto: !!a.auto, lanes: a.lanes as Plan["lanes"] ?? plan.lanes }; return plan;
    case "design_plan_add": {
      const c = a.card as NewCard, number = next++, id = "PVTI_" + number;
      plan = { ...plan, cards: [...plan.cards, card(number, "planned", c.title, c.category, c.tags, "Added when you asked for it", 0, { updated_at: Date.now(), under: c.under ?? null })] };
      say(number, c.title, "Added to Planned", "You asked for it", "You");
      return { number, plan };
    }
    case "design_plan_start": { const c = plan.cards.find(x => x.number === a.number)!; play(c.id, c.title, changed); return null; }
    case "design_plan_move": {
      const c = plan.cards.find(x => x.id === a.id)!, lane = a.lane as Lane;
      say(c.number, c.title, `${names[c.lane ?? "planned"]} → ${names[lane]}`, "", "You");
      put(c.id, { lane, column: columns[lane], reason: "" });
      return plan;
    }
    case "design_plan_doc": return planDocs[String(a.id)][Number(a.version) - 1];
    case "design_plan_doc_save": {
      const id = a.id ? String(a.id) : "d" + Date.now(), old = plan.docs.find(d => d.id === id), title = String(a.title);
      planDocs[id] = [...(planDocs[id] ?? []), String(a.text)];
      const doc = { id, title, version: planDocs[id].length, author: "You", updated_at: Date.now(), cards: old?.cards ?? (a.number ? [Number(a.number)] : []), behind: null, part: old?.part ?? null };
      plan = { ...plan, docs: [doc, ...plan.docs.filter(d => d.id !== id)] };
      return plan;
    }
    case "design_plan_drop": plan = { ...plan, cards: plan.cards.filter(c => c.id !== a.id) }; return plan;
    case "design_plan_part_save": {
      const p = a.part as PartChange, old = plan.parts.find(x => x.id === p.id);
      const next = { ...(old ?? part("p" + Date.now(), null, "System", "", "")), ...p, id: old?.id ?? "p" + Date.now(), parent: p.parent === undefined ? old?.parent ?? null : p.parent || null, by: "You", updated_at: Date.now() };
      plan = { ...plan, parts: old && old.parent === next.parent ? plan.parts.map(x => x.id === next.id ? next : x) : [...plan.parts.filter(x => x.id !== next.id), next] };
      return plan;
    }
    case "design_plan_part_remove": {
      const up = plan.parts.find(x => x.id === a.id)?.parent ?? null, moved = <T extends { part: string | null }>(x: T) => x.part === a.id ? { ...x, part: up } : x;
      plan = { ...plan, parts: plan.parts.filter(x => x.id !== a.id).map(x => x.parent === a.id ? { ...x, parent: up } : x), cards: plan.cards.map(moved), docs: plan.docs.map(moved) };
      return plan;
    }
    case "design_plan_file": {
      const to = a.part ? String(a.part) : null;
      plan = { ...plan, cards: plan.cards.map(c => a.number && c.number === a.number ? { ...c, part: to } : c), docs: plan.docs.map(d => a.doc && d.id === a.doc ? { ...d, part: to } : d) };
      return plan;
    }
    case "design_plan_arrange": return null;
    case "design_plan_tag": put(String(a.id), { category: a.category as PlanCard["category"], tags: a.tags as string[] }); return plan;
  }
}
