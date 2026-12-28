// A weekly coin model for any game: coin made, coin destroyed, coin that only changes hands.
// Everything is counted in whole copper over a period of whole weeks and per 100 players, so nothing is ever
// rounded except the fees that the game itself rounds. A weekly amount is a period total divided by its weeks.
// Every default is an invented sample value.
import type { EconomyReference } from "./types";

export const GOLD = 10_000;
export const POPULATIONS = [100, 500, 1_000, 2_000, 5_000, 10_000] as const;
/** Raise it when a formula changes, so that a saved result can say why it differs. */
export const MODEL = 1;

export type Rounding = "nearest" | "down" | "up";
export interface Assumptions {
  jobs: number; jobPay: number; fullJobs: number; taperPercent: number; payCap: number;
  hunterShare: number; hunts: number[]; partyBonus: number; otherMint: number;
  stallSales: number; salePrice: number; /** Hundredths of a percent. */ stallFee: number; rounding: Rounding;
  plots: number; landTax: number;
  orderFee: number; makers: number; makerPay: number; salesPerOrder: number;
  lotFee: number; lotPrice: number;
  eventFee: number; eventCapacity: number; weeks: number;
  orders: number; ordersMoved: number; lots: number; lotsMoved: number; eventRequests: number; skippedSales: number;
  ordersWaiting: number; treasury: number;
  purchase: string; purchasePrice: number; playDays: number;
}
export type NumberKey = { [K in keyof Assumptions]: Assumptions[K] extends number ? K : never }[keyof Assumptions];

export const DEFAULTS: Assumptions = {
  jobs: 6, jobPay: 8, fullJobs: 4, taperPercent: 50, payCap: 120,
  hunterShare: 10, hunts: [30, 45], partyBonus: 10, otherMint: 5,
  stallSales: 8, salePrice: 100, stallFee: 300, rounding: "nearest",
  plots: 30, landTax: 50,
  orderFee: 5, makers: 2, makerPay: 90, salesPerOrder: 2,
  lotFee: 9, lotPrice: 150,
  eventFee: 250, eventCapacity: 3, weeks: 4,
  orders: 40, ordersMoved: 40, lots: 0, lotsMoved: 0, eventRequests: 0, skippedSales: 0,
  ordersWaiting: 5, treasury: 1,
  purchase: "a first good tool", purchasePrice: 150, playDays: 4,
};

export type Group = "made" | "today" | "fees" | "use" | "held" | "buy";
export const GROUPS: readonly { id: Group; title: string; about: string; proposed?: boolean }[] = [
  { id: "made", title: "Coin the game makes", about: "Job pay and hunts put new coin into players' purses." },
  { id: "today", title: "Fees and taxes today", about: "Coin these take is destroyed." },
  { id: "fees", title: "Proposed fees", about: "None of these exists until your game has it.", proposed: true },
  { id: "use", title: "How much the services are used", about: "A guess to try out, not a prediction.", proposed: true },
  { id: "held", title: "Coin set aside", about: "Reserved payments and a town treasury hold coin. They don't destroy it." },
  { id: "buy", title: "Something a newcomer wants", about: "Used only to count days of work." },
];
export interface Field { key: NumberKey; group: Group; label: string; unit: string; min: number; max: number; /** End of the slider. */ slide?: number; /** Shown value = stored value / scale. */ scale?: number; help?: string }
const f = (key: NumberKey, group: Group, label: string, unit: string, max: number, more: Partial<Field> = {}): Field => ({ key, group, label, unit, min: 0, max, ...more });
export const FIELDS: readonly Field[] = [
  f("jobs", "made", "Jobs per player", "a week", 200),
  f("jobPay", "made", "Pay for one job", "copper", 100_000),
  f("fullJobs", "made", "Jobs at full pay", "a week", 200, { help: "Later jobs pay the lower rate below." }),
  f("taperPercent", "made", "Pay for later jobs", "% of full pay", 100),
  f("payCap", "made", "Most a player can earn from jobs or hunts", "copper a week", 1_000_000, { help: "0 means no limit." }),
  f("hunterShare", "made", "Players who hunt in a party instead of doing jobs", "of 100", 100, { slide: 100 }),
  f("partyBonus", "made", "Bonus for hunting in a party", "%", 500),
  f("otherMint", "made", "Other new coin per player", "copper a week", 100_000),
  f("stallSales", "today", "Stall purchases per player", "a week", 100),
  f("salePrice", "today", "Price of a usual purchase", "copper", 1_000_000, { min: 1 }),
  f("stallFee", "today", "Stall fee", "% of the price", 10_000, { scale: 100 }),
  f("plots", "today", "Taxed plots per 100 players", "plots", 10_000),
  f("landTax", "today", "Tax for one plot", "copper a week", 1_000_000),
  f("orderFee", "fees", "Fee for one shared order", "copper", 1_000_000),
  f("makers", "fees", "Makers in one order", "players", 50, { min: 1 }),
  f("makerPay", "fees", "Pay for each maker", "copper", 1_000_000),
  f("salesPerOrder", "fees", "Stall sales one order can replace", "sales", 50),
  f("lotFee", "fees", "Fee for one auction", "copper", 1_000_000),
  f("lotPrice", "fees", "Price of one auctioned lot", "copper", 1_000_000, { min: 1 }),
  f("eventFee", "fees", "Fee to sponsor one event", "copper", 1_000_000),
  f("eventCapacity", "fees", "Events that fit per 100 players", "a period", 1_000),
  f("weeks", "fees", "Length of a period", "weeks", 52, { min: 1, help: "Events are rare, so whole events are counted over several weeks." }),
  f("orders", "use", "Orders per 100 players", "a week", 10_000, { slide: 150 }),
  f("ordersMoved", "use", "Orders that replace stall sales", "a week", 10_000, { slide: 150 }),
  f("lots", "use", "Auctions per 100 players", "a week", 10_000, { slide: 150 }),
  f("lotsMoved", "use", "Auctions that replace a stall sale", "a week", 10_000, { slide: 150 }),
  f("eventRequests", "use", "Sponsors who ask, per 100 players", "a period", 10_000, { slide: 20 }),
  f("skippedSales", "use", "Purchases a sponsor skips for one event", "purchases", 10_000, { slide: 40 }),
  f("ordersWaiting", "held", "Orders newly waiting per 100 players", "a week", 10_000, { help: "Their pay is reserved until the work is delivered." }),
  f("treasury", "held", "Paid into a town treasury per player", "copper a week", 100_000),
  f("purchasePrice", "buy", "Its price", "copper", 100_000_000, { min: 1 }),
  f("playDays", "buy", "Days played", "a week", 7, { min: 1 }),
];
const ROUNDINGS: readonly Rounding[] = ["nearest", "down", "up"];

export interface Problem { key: keyof Assumptions | "logins"; message: string }
const show = (n: number) => n.toLocaleString("en-US");

/** The fee on one price, rounded the way the game rounds it. */
export function feeOn(price: number, a: Pick<Assumptions, "stallFee" | "rounding">): number {
  const x = price * a.stallFee;
  return a.rounding === "up" ? Math.ceil(x / 10_000) : Math.floor((a.rounding === "down" ? x : x + 5_000) / 10_000);
}
const capped = (coin: number, a: Assumptions) => a.payCap ? Math.min(coin, a.payCap) : coin;
/** What a player who does only jobs earns in a week. */
export const ordinaryPay = (a: Assumptions) =>
  capped(Math.min(a.jobs, a.fullJobs) * a.jobPay + Math.max(0, a.jobs - a.fullJobs) * Math.floor(a.jobPay * a.taperPercent / 100), a);
export const hunterPay = (a: Assumptions) => capped(a.hunts.reduce((s, c) => s + c + Math.floor(c * a.partyBonus / 100), 0), a);

const served = (a: Assumptions) => Math.min(a.eventRequests, a.eventCapacity);

export function validate(a: Assumptions, logins = 100): Problem[] {
  const out: Problem[] = [];
  if (!Number.isSafeInteger(logins) || logins < 100 || logins > 1_000_000 || logins % 100) out.push({ key: "logins", message: "Weekly active logins must be a multiple of 100, from 100 to 1,000,000." });
  for (const { key, label, min, max, scale = 1 } of FIELDS) {
    const v = a[key];
    if (!Number.isSafeInteger(v) || v < min || v > max)
      out.push({ key, message: `${label}: enter ${scale > 1 ? "a number" : "a whole number"} from ${show(min / scale)} to ${show(max / scale)}.` });
  }
  if (!Array.isArray(a.hunts) || a.hunts.length > 20 || a.hunts.some(c => !Number.isSafeInteger(c) || c < 0 || c > 100_000))
    out.push({ key: "hunts", message: "Pay for each hunt: enter up to 20 whole numbers from 0 to 100,000, with commas between them." });
  if (!ROUNDINGS.includes(a.rounding)) out.push({ key: "rounding", message: "Choose how the stall fee is rounded." });
  if (typeof a.purchase !== "string" || a.purchase.length > 80) out.push({ key: "purchase", message: "Its name can have up to 80 letters." });
  if (out.length) return out;
  if (a.ordersMoved > a.orders) out.push({ key: "ordersMoved", message: `Only ${show(a.orders)} orders are made, so no more than that can replace stall sales.` });
  if (a.lotsMoved > a.lots) out.push({ key: "lotsMoved", message: `Only ${show(a.lots)} auctions are held, so no more than that can replace a stall sale.` });
  const gone = lostSales(a), sold = a.stallSales * 100 * a.weeks;
  if (!out.length && gone > sold) out.push({ key: "stallSales", message: `The services would replace ${show(gone)} stall sales in ${a.weeks} weeks, but 100 players only make ${show(sold)}. Lower the replaced sales or raise the stall purchases.` });
  return out;
}
/** Stall sales replaced per 100 players in a period. */
const lostSales = (a: Assumptions) => (a.ordersMoved * a.salesPerOrder + a.lotsMoved) * a.weeks + served(a) * a.skippedSales;

/** Totals in copper for the whole population over `weeks` weeks. */
export interface Result {
  logins: number; weeks: number;
  jobMint: number; huntMint: number; otherMint: number; minted: number;
  land: number; stallBefore: number; stallKept: number;
  lostToOrders: number; lostToLots: number; lostToEvents: number; stallLost: number;
  orderFees: number; lotFees: number; eventFees: number; newFees: number;
  destroyedBefore: number; destroyed: number;
  /** New fees minus the old fees they displace. Below zero, less coin is destroyed than before. */
  added: number;
  netBefore: number; net: number;
  /** Paid by one player to another. Never destroyed. */
  serviceTrade: number; stallTrade: number;
  /** Coin newly set aside. It still exists. */
  reserved: number; treasury: number; purses: number;
  requested: number; eventsHeld: number; turnedAway: number; places: number;
}

export function simulate(a: Assumptions, logins: number): Result {
  const problems = validate(a, logins);
  if (problems.length) throw new RangeError(problems[0].message);
  const towns = logins / 100, span = towns * a.weeks;
  const jobMint = (100 - a.hunterShare) * ordinaryPay(a) * span, huntMint = a.hunterShare * hunterPay(a) * span, otherMint = 100 * a.otherMint * span;
  const minted = jobMint + huntMint + otherMint;
  const usual = feeOn(a.salePrice, a), dear = feeOn(a.lotPrice, a), events = served(a) * towns;
  // An auctioned lot that would have been sold at a stall counts there at its own price, before and after.
  const lostToOrders = a.ordersMoved * a.salesPerOrder * usual * span, lostToLots = a.lotsMoved * dear * span, lostToEvents = events * a.skippedSales * usual;
  const stallLost = lostToOrders + lostToLots + lostToEvents;
  const sold = a.stallSales * 100 - a.lotsMoved;
  const stallBefore = sold * usual * span + lostToLots, stallKept = stallBefore - stallLost;
  const land = a.plots * a.landTax * span;
  const orderFees = a.orders * a.orderFee * span, lotFees = a.lots * a.lotFee * span, eventFees = events * a.eventFee;
  const newFees = orderFees + lotFees + eventFees, destroyedBefore = land + stallBefore, destroyed = land + stallKept + newFees;
  const reserved = a.ordersWaiting * a.makers * a.makerPay * span, treasury = a.treasury * 100 * span;
  const net = minted - destroyed;
  const r: Result = {
    logins, weeks: a.weeks, jobMint, huntMint, otherMint, minted, land, stallBefore, stallKept, lostToOrders, lostToLots, lostToEvents, stallLost,
    orderFees, lotFees, eventFees, newFees, destroyedBefore, destroyed, added: newFees - stallLost, netBefore: minted - destroyedBefore, net,
    serviceTrade: (a.orders * a.makers * a.makerPay + a.lots * a.lotPrice) * span,
    stallTrade: ((sold - a.ordersMoved * a.salesPerOrder) * span - events * a.skippedSales) * a.salePrice,
    reserved, treasury, purses: net - reserved - treasury,
    requested: a.eventRequests * towns, eventsHeld: events, turnedAway: (a.eventRequests - served(a)) * towns, places: a.eventCapacity * towns,
  };
  // Below 2^53 every sum and product above is exact.
  if (Object.values(r).some(v => !Number.isSafeInteger(v))) throw new RangeError("These amounts are too large to count exactly. Lower the prices, the period or the number of players.");
  return r;
}

export interface Unit { id: "order" | "lot" | "event"; name: string; fee: number; sales: number; price: number; each: number; lost: number; change: number }
/** One use of each service that takes the place of stall sales. */
export function units(a: Assumptions): Unit[] {
  const unit = (id: Unit["id"], name: string, fee: number, sales: number, price: number): Unit => {
    const each = feeOn(price, a);
    return { id, name, fee, sales, price, each, lost: sales * each, change: fee - sales * each };
  };
  return [unit("order", "One order", a.orderFee, a.salesPerOrder, a.salePrice), unit("lot", "One auction", a.lotFee, 1, a.lotPrice), unit("event", "One sponsored event", a.eventFee, a.skippedSales, a.salePrice)];
}
/** Days of ordinary work for a price, in whole played days. Null: ordinary work pays nothing. */
export function daysOfWork(a: Assumptions): number | null {
  const pay = ordinaryPay(a);
  return pay ? Math.ceil(a.purchasePrice * a.playDays / pay) : null;
}

// ---- ready scenarios
export interface Scenario { id: string; name: string; about: string; change: Partial<Assumptions> }
const USE = ["orders", "ordersMoved", "lots", "lotsMoved", "eventRequests", "skippedSales"] as const;
/** A price at which the stall fee is about twice the fixed auction fee. */
const dearPrice = (a: Assumptions) => a.stallFee ? Math.min(1_000_000, Math.max(100, Math.ceil(a.lotFee * 2 * 100 / a.stallFee) * 100)) : 10_000;

/** `start` gives the ordinary lot price back after the scenario with expensive lots. */
export function scenarios(a: Assumptions, start: Assumptions = DEFAULTS): Scenario[] {
  const dear = dearPrice(a), lotPrice = a.lotPrice === dear ? start.lotPrice : a.lotPrice;
  const weekly = a.stallSales * 100, fits = (orders: number) => Math.min(orders, a.salesPerOrder ? Math.floor(weekly / a.salesPerOrder) : orders);
  const make = (id: string, name: string, about: string, use: number[], more: Partial<Assumptions> = {}): Scenario =>
    ({ id, name, about, change: { ...Object.fromEntries(USE.map((k, i) => [k, use[i]])), lotPrice, ...more } });
  return [
    make("displaced", "Sales displaced", "Every shared order takes the place of stall sales.", [40, fits(40), 0, 0, 0, 0]),
    make("none", "No uptake", "Nobody uses the new services.", [0, 0, 0, 0, 0, 0]),
    make("quiet", "Quiet", "A few orders and auctions, half of the orders taken from stalls.", [8, fits(4), 4, Math.min(4, weekly), Math.min(1, a.eventCapacity), 0]),
    make("busy", "Busy", "Many orders and auctions that didn't exist before, and every event is sponsored.", [40, 0, 20, 0, a.eventCapacity, 0]),
    make("crowded", "Too many sponsors", "Four sponsors ask for every event. Only one can have it.", [40, 0, 20, 0, Math.max(4, a.eventCapacity * 4), 0]),
    make("dear", "Expensive lots", "Costly goods move from stalls to auctions with a fixed fee.", [0, 0, 20, Math.min(20, weekly), 0, 0], { lotPrice: dear }),
  ];
}
export const same = (a: Assumptions, b: Partial<Assumptions>) => Object.entries(b).every(([k, v]) => JSON.stringify(a[k as keyof Assumptions]) === JSON.stringify(v));

// ---- reading what was saved or came with the files. Neither is trusted.
const object = (v: unknown): Record<string, unknown> | null => v && typeof v === "object" && !Array.isArray(v) ? v as Record<string, unknown> : null;
/** Keeps only known names with values of the right type. */
export function readPartial(value: unknown): Partial<Assumptions> {
  const from = object(value) ?? {}, out: Record<string, unknown> = {};
  for (const [key, normal] of Object.entries(DEFAULTS)) {
    const v = Object.hasOwn(from, key) ? from[key] : undefined;
    if (Array.isArray(normal) ? Array.isArray(v) && v.every(x => typeof x === "number") : typeof v === typeof normal) out[key] = v;
  }
  return out as Partial<Assumptions>;
}
export interface SavedValue { model: number; take: number; logins: number; assumptions: Assumptions; /** Weekly net × weeks, to notice a changed model. */ net: number }
export function readSaved(value: unknown): SavedValue | null {
  const v = object(value), part = readPartial(v?.assumptions);
  if (!v || Object.keys(part).length !== Object.keys(DEFAULTS).length) return null;
  const assumptions = part as Assumptions, logins = Number(v.logins);
  if (validate(assumptions, logins).length) return null;
  return { model: Number(v.model) || 0, take: Number(v.take) || 1, logins, assumptions, net: Number(v.net) };
}

/** What a study brought besides its rows, in this model's own words. */
export interface Study { rows: Record<string, string | number>[]; assumptions: Partial<Assumptions>; cases: Map<string, Partial<Assumptions>>; mixes: Map<string, Partial<Assumptions>> }
export function readStudy(reference: EconomyReference | undefined): Study {
  const from = (object(reference) ?? {}) as Record<string, unknown>;
  const map = (v: unknown) => new Map(Object.entries(object(v) ?? {}).map(([k, x]) => [k, readPartial(x)] as const).filter(([, x]) => Object.keys(x).length));
  const rows = Array.isArray(reference?.rows) ? reference.rows.filter(r => object(r)) : [];
  // Counts over several weeks are in columns such as "events_4wk". Only that says how long the study's period is.
  const weeks = Number(rows.flatMap(r => Object.keys(r)).map(k => /_(\d{1,2})wk$/.exec(k)?.[1]).find(Boolean) ?? 0);
  const cases = map(from.caseColumns ? readCases(from.caseColumns, from.cases, weeks || 1) : from.cases);
  return { rows, assumptions: { ...(weeks ? { weeks } : {}), ...readFees(from.fees), ...readPartial(from.assumptions) }, cases, mixes: map(from.mixes) };
}
/** Fees by service name. The one that is neither an order nor an auction can only be the event, if just one is left. */
function readFees(value: unknown): Partial<Assumptions> {
  const fees = Object.entries(object(value) ?? {}).filter((e): e is [string, number] => typeof e[1] === "number"), out: Partial<Assumptions> = {};
  const rest = fees.filter(([name, fee]) => /order|maker/.test(name) ? (out.orderFee = fee, false) : /auction|lot/.test(name) ? (out.lotFee = fee, false) : true);
  if (rest.length === 1) out.eventFee = rest[0][1];
  return out;
}
/** Turns a study that lists its cases as columns (rates per 100 logins a week) into cases for this model.
 *  A rate that isn't a whole number over the period is left out, as part of an order can't be charged. */
export function readCases(columns: unknown, cases: unknown, weeks: number): Record<string, Partial<Assumptions>> {
  if (!Array.isArray(columns)) return {};
  const keys = columns.map((c): NumberKey | null => {
    const s = String(c).toLowerCase();
    return /^lost_.*sales_per_/.test(s) ? "skippedSales" : /^orders?_(shifted|moved)/.test(s) ? "ordersMoved" : /^lots?_(shifted|moved)/.test(s) ? "lotsMoved" :
      /^orders?_per_100/.test(s) ? "orders" : /^lots?_per_100/.test(s) ? "lots" : /requests?_per_100/.test(s) ? "eventRequests" : null;
  });
  return Object.fromEntries(Object.entries(object(cases) ?? {}).flatMap(([name, list]) => {
    if (!Array.isArray(list) || list.length !== keys.length || keys.includes(null)) return [];
    const values = list.map((v, i) => keys[i] === "eventRequests" ? Math.round(Number(v) * weeks * 1e6) / 1e6 : Number(v));
    return values.every(Number.isSafeInteger) ? [[name, Object.fromEntries(keys.map((k, i) => [k, values[i]]))]] : [];
  }));
}

/** The study columns that this model also calculates, and how. Weekly copper. */
const COLUMNS: Record<string, [string, (r: Result) => number]> = {
  job_mint_c: ["Made by jobs and hunts", r => r.jobMint + r.huntMint], other_mint_c: ["Other new coin", r => r.otherMint], mint_c: ["Made", r => r.minted],
  land_c: ["Land tax", r => r.land], baseline_stall_c: ["Stall fees before", r => r.stallBefore], retained_stall_fee_c: ["Stall fees kept", r => r.stallKept],
  gross_new_fees_c: ["New fees", r => r.newFees], lost_stall_fee_c: ["Stall fees lost", r => r.stallLost], incremental_burn_c: ["Change in coin destroyed", r => r.added],
  total_burn_c: ["Destroyed", r => r.destroyed], net_c: ["Net change", r => r.net],
};
export const checkedColumns = (rows: Study["rows"]) => Object.keys(COLUMNS).filter(c => rows.some(r => c in r));
export const columnTitle = (c: string) => COLUMNS[c]?.[0] ?? c;
export interface Check { row: Record<string, string | number>; status: "match" | "differs" | "skipped"; why?: string; differences: { column: string; expected: number; got: number }[] }
/** Runs the model for each row of a study. `chosen` says which scenario the current assumptions describe, for a study without its own cases. */
export function checkStudy(study: Study, a: Assumptions, chosen?: string): Check[] {
  const columns = checkedColumns(study.rows);
  return study.rows.map(row => {
    const skip = (why: string): Check => ({ row, status: "skipped", why, differences: [] });
    const scenario = String(row.scenario ?? ""), mix = String(row.mix ?? "");
    const use = study.cases.get(scenario) ?? (scenario === chosen ? {} : null);
    if (!use) return skip("The files don't say what this scenario assumes.");
    // "ordinary" is the study's name for a week without party hunts. Any other mix uses the entered share.
    const all = { ...a, ...use, ...(study.mixes.get(mix) ?? (mix === "ordinary" ? { hunterShare: 0 } : {})) };
    let r: Result;
    try { r = simulate(all, Number(row.logins)); } catch (e) { return skip((e as Error).message); }
    // Compared as period totals, so nothing is rounded.
    const differences = columns.filter(c => c in row && Number(row[c]) * r.weeks !== COLUMNS[c][1](r)).map(c => ({ column: c, expected: Number(row[c]), got: COLUMNS[c][1](r) / r.weeks }));
    return { row, status: differences.length ? "differs" : "match", differences };
  });
}

// ---- words and files
/** An amount as people read it. Rounded only for reading. */
export function coin(copper: number, sign = false): string {
  const n = Math.abs(copper), gold = n >= GOLD;
  const text = gold ? (n / GOLD).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 }) + " gold" : n.toLocaleString("en-US", { maximumFractionDigits: 1 }) + "c";
  return (copper < 0 ? "−" : sign && copper > 0 ? "+" : "") + text;
}
export const weekly = (r: Result, total: number, sign = false) => coin(total / r.weeks, sign);
export const inYear = (r: Result) => r.net * 52 / r.weeks;

const LINES: [string, (r: Result) => number][] = [
  ["Made by jobs", r => r.jobMint], ["Made by party hunts", r => r.huntMint], ["Other new coin", r => r.otherMint], ["Made in all", r => r.minted],
  ["Land tax", r => r.land], ["Stall fees before", r => r.stallBefore], ["Stall fees kept", r => r.stallKept], ["Stall fees lost", r => r.stallLost],
  ["Order fees", r => r.orderFees], ["Auction fees", r => r.lotFees], ["Event fees", r => r.eventFees], ["New fees", r => r.newFees],
  ["Destroyed before", r => r.destroyedBefore], ["Destroyed", r => r.destroyed], ["Change in coin destroyed", r => r.added], ["Net change", r => r.net],
  ["Paid between players through the services", r => r.serviceTrade], ["Paid between players at stalls", r => r.stallTrade],
  ["Newly reserved", r => r.reserved], ["Newly in the treasury", r => r.treasury],
];
const cell = (v: string | number) => {
  // A spreadsheet runs text that starts like a formula.
  const s = typeof v === "string" && /^[=+\-@\t\r]/.test(v) ? "'" + v : String(v);
  return /[",\n\r]/.test(s) ? `"${s.replaceAll('"', '""')}"` : s;
};
export function toCsv(name: string, a: Assumptions, populations: readonly number[] = POPULATIONS): string {
  const lines: (string | number)[][] = [["Scenario", "Weekly active logins", "Weeks in the totals", ...LINES.map(([t]) => t + " (copper, whole period)")]];
  for (const n of populations) { const r = simulate(a, n); lines.push([name, n, r.weeks, ...LINES.map(([, get]) => get(r))]); }
  lines.push([], ["Assumption", "Value", "Unit"], ...FIELDS.map(x => [x.label, a[x.key] / (x.scale ?? 1), x.unit]), ["Pay for each hunt", a.hunts.join(" "), "copper"], ["Stall fee rounding", a.rounding, ""], ["Wanted item", a.purchase, ""]);
  return lines.map(l => l.map(cell).join(",")).join("\r\n") + "\r\n";
}
export function toJson(name: string, a: Assumptions, logins: number, revision: string): string {
  return JSON.stringify({
    kind: "council-economy-scenario", model: MODEL, name, revision, logins, assumptions: a,
    note: "Proposed fees are hypothetical. Results are copper totals for the whole period in `weeks`. 10,000 copper = 1 gold.",
    results: POPULATIONS.map(n => simulate(a, n)),
  }, null, 2) + "\n";
}
