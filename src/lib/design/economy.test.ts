import { describe, expect, it } from "vitest";
import { checkStudy, coin, daysOfWork, DEFAULTS, feeOn, FIELDS, hunterPay, ordinaryPay, POPULATIONS, readCases, readPartial, readSaved, readStudy, same, scenarios, simulate, toCsv, toJson, units, validate, type Assumptions } from "./economy";

const NONE = { orders: 0, ordersMoved: 0, lots: 0, lotsMoved: 0, eventRequests: 0, skippedSales: 0 };
const make = (more: Partial<Assumptions> = {}): Assumptions => ({ ...DEFAULTS, ...NONE, ...more });
const scenario = (id: string, a = DEFAULTS) => ({ ...a, ...scenarios(a).find(s => s.id === id)!.change });

describe("coin made and destroyed", () => {
  it("adds up by hand for 100 players and four weeks", () => {
    // Jobs: 4 at 8c and 2 at 4c are 40c. Hunts: 33c + 49c (49.5 rounded down) are 82c.
    expect([ordinaryPay(DEFAULTS), hunterPay(DEFAULTS)]).toEqual([40, 82]);
    expect(simulate(make(), 100)).toMatchObject({
      weeks: 4, jobMint: 90 * 40 * 4, huntMint: 10 * 82 * 4, otherMint: 2_000, minted: 19_680,
      land: 6_000, stallBefore: 6_400, destroyed: 12_400, net: 7_280, netBefore: 7_280, added: 0, newFees: 0,
    });
  });
  it("caps pay and lowers it for later jobs", () => {
    expect(ordinaryPay(make({ payCap: 35 }))).toBe(35);
    expect(ordinaryPay(make({ payCap: 0, jobs: 100 }))).toBe(32 + 96 * 4);
    expect(hunterPay(make({ payCap: 50 }))).toBe(50);
  });
  it("changes nothing when nobody uses the services", () => {
    const r = simulate(scenario("none"), 1_000);
    expect([r.newFees, r.stallLost, r.added, r.serviceTrade]).toEqual([0, 0, 0, 0]);
    expect(r.net).toBe(r.netBefore);
  });
  it("counts net as minted minus destroyed in every scenario", () => {
    for (const s of scenarios(DEFAULTS)) {
      const r = simulate({ ...DEFAULTS, ...s.change }, 500);
      expect(r.net).toBe(r.minted - r.destroyed);
      expect(r.destroyed).toBe(r.land + r.stallKept + r.newFees);
      expect(r.destroyed - r.destroyedBefore).toBe(r.newFees - r.stallLost);
    }
  });
});

describe("new fees and the fees they displace", () => {
  it("destroys 2c less when a 4c order replaces three sales that destroyed 2c each", () => {
    const r = simulate(make({ orders: 1, ordersMoved: 1, weeks: 1 }), 100);
    expect([r.newFees, r.stallLost, r.added]).toEqual([4, 6, -2]);
    expect(r.net).toBe(r.netBefore + 2);
    expect(units(DEFAULTS)[0]).toMatchObject({ fee: 4, sales: 3, each: 2, lost: 6, change: -2 });
  });
  it("destroys the whole fee when the order replaces a free direct trade", () => {
    expect(simulate(make({ orders: 1, weeks: 1 }), 100).added).toBe(4);
  });
  it("backfires for expensive lots with a fixed fee", () => {
    expect(simulate(make({ lots: 1, lotsMoved: 1, lotPrice: 450, weeks: 1 }), 100).added).toBe(0);
    expect(simulate(make({ lots: 1, lotsMoved: 1, lotPrice: 900, weeks: 1 }), 100).added).toBe(-9);
    expect(simulate(scenario("dear"), 100).added).toBeLessThan(0);
  });
  it("charges only the events that fit", () => {
    const full = simulate(make({ eventRequests: 3, skippedSales: 5 }), 1_000), crowded = simulate(make({ eventRequests: 12, skippedSales: 5 }), 1_000);
    expect(crowded).toMatchObject({ requested: 120, eventsHeld: 30, places: 30, turnedAway: 90, eventFees: 7_500, stallLost: 300 });
    expect(crowded.destroyed).toBe(full.destroyed);
    expect(simulate(make({ eventRequests: 12, eventCapacity: 0, skippedSales: 5 }), 100)).toMatchObject({ eventsHeld: 0, added: 0 });
  });
});

it("never destroys what players pay each other, reserve or put in a treasury", () => {
  const plain = simulate(make({ orders: 10 }), 100);
  const rich = simulate(make({ orders: 10, makerPay: 9_000, ordersWaiting: 50, treasury: 30 }), 100);
  expect(rich.serviceTrade).toBeGreaterThan(plain.serviceTrade);
  expect([rich.destroyed, rich.net]).toEqual([plain.destroyed, plain.net]);
  expect(rich.purses + rich.reserved + rich.treasury).toBe(rich.net);
});

it("rounds a fee as the game does, exactly at the half", () => {
  const fee = (price: number, rounding: Assumptions["rounding"]) => feeOn(price, { stallFee: 200, rounding });
  expect([fee(24, "nearest"), fee(25, "nearest"), fee(75, "nearest")]).toEqual([0, 1, 2]);
  expect([fee(99, "down"), fee(101, "up"), fee(100, "up")]).toEqual([1, 3, 2]);
  // 1.15% of 1,000 is 11.5. Floating point gives 11.499999999999998.
  expect(feeOn(1_000, { stallFee: 115, rounding: "nearest" })).toBe(12);
});

it("is the same for one player in every population", () => {
  for (const s of scenarios(DEFAULTS)) {
    const a = { ...DEFAULTS, ...s.change }, one = simulate(a, 100);
    for (const n of POPULATIONS) for (const [k, v] of Object.entries(simulate(a, n))) if (k !== "weeks") expect(v).toBe(one[k as keyof typeof one] * (n / 100));
  }
});

describe("wrong input", () => {
  const says = (more: Partial<Assumptions>, logins?: number) => validate(make(more), logins).map(p => p.message).join(" ");
  it("explains what to enter", () => {
    expect(validate(DEFAULTS)).toEqual([]);
    expect(says({ orders: 1.5 })).toBe("Orders per 100 players: enter a whole number from 0 to 10,000.");
    expect(says({ salePrice: NaN })).toContain("from 1 to 1,000,000");
    expect(says({ stallFee: 10_001 })).toContain("from 0 to 100.");
    expect(says({ hunts: [1, NaN] })).toContain("commas");
    expect(says({ orders: 2, ordersMoved: 3 })).toContain("Only 2 orders");
    expect(says({ lots: 0, lotsMoved: 1 })).toContain("Only 0 auctions");
    expect(says({ orders: 300, ordersMoved: 300 })).toContain("3,600 stall sales in 4 weeks, but 100 players only make 3,200");
    expect(says({}, 150)).toContain("multiple of 100");
    expect(says({ rounding: "sideways" as "up" })).toContain("rounded");
  });
  it("refuses to count what it can't count exactly", () => {
    expect(() => simulate(make({ orders: -1 }), 100)).toThrow(RangeError);
    expect(() => simulate(make({ orders: 10_000, makers: 50, makerPay: 1_000_000 }), 1_000_000)).toThrow("too large");
  });
  it("keeps every ready scenario valid when there are few or no stall sales", () => {
    for (const stallSales of [0, 1, 100]) for (const stallFee of [0, 200]) {
      const a = make({ stallSales, stallFee });
      for (const s of scenarios(a)) expect(validate({ ...a, ...s.change })).toEqual([]);
    }
  });
});

it("puts the usual lot price back after the scenario with expensive lots", () => {
  const dear = scenario("dear");
  expect(dear.lotPrice).toBe(900);
  expect(same(dear, scenarios(dear).find(s => s.id === "dear")!.change)).toBe(true);
  expect(scenario("busy", dear).lotPrice).toBe(DEFAULTS.lotPrice);
  expect(scenario("busy", make({ lotPrice: 777 })).lotPrice).toBe(777);
});

it("counts a newcomer's days in whole days, and says when there's no pay", () => {
  expect(daysOfWork(make())).toBe(15);
  expect(daysOfWork(make({ purchasePrice: 151 }))).toBe(16);
  expect(daysOfWork(make({ jobPay: 0 }))).toBeNull();
});

it("reads saved values without trusting them", () => {
  expect(readPartial({ orders: "9", lots: 3, hunts: ["x"], other: 1, __proto__: { jobs: 5 } })).toEqual({ lots: 3 });
  expect(readSaved({ model: 1, take: 2, logins: 500, net: 5, assumptions: DEFAULTS })).toMatchObject({ take: 2, logins: 500, assumptions: DEFAULTS });
  for (const bad of [null, 3, {}, { logins: 500, assumptions: { orders: 1 } }, { logins: 7, assumptions: DEFAULTS }, { logins: 100, assumptions: { ...DEFAULTS, orders: -4 } }]) expect(readSaved(bad)).toBeNull();
});

describe("results that came with the files", () => {
  // By hand: 100 players make 4,920c a week with hunters or 4,500c without, and destroy 3,100c before new fees.
  const rows = [
    { logins: 100, mix: "ordinary", scenario: "calm", mint_c: 4_500, net_c: 1_400, incremental_burn_c: 0 },
    { logins: 200, mix: "mixed", scenario: "moved", mint_c: 9_840, net_c: 3_644, incremental_burn_c: -4 },
  ];
  const cases = { calm: NONE, moved: { ...NONE, orders: 1, ordersMoved: 1 } };
  it("matches exactly, or shows the difference", () => {
    const study = readStudy({ rows, cases } as never);
    expect(checkStudy(study, DEFAULTS).map(c => c.status)).toEqual(["match", "match"]);
    const [, off] = checkStudy(study, { ...DEFAULTS, orderFee: 5 });
    expect(off).toMatchObject({ status: "differs", differences: [{ column: "incremental_burn_c", expected: -4, got: -2 }, { column: "net_c", expected: 3_644, got: 3_642 }] });
  });
  it("doesn't guess what a scenario means", () => {
    const study = readStudy({ rows });
    expect(checkStudy(study, make()).every(c => c.status === "skipped")).toBe(true);
    expect(checkStudy(study, make(), "calm").map(c => c.status)).toEqual(["match", "skipped"]);
  });
  it("reads cases listed as columns, and leaves out parts of an event", () => {
    const columns = ["orders_per_100", "lots_per_100", "orders_shifted_per_100", "lots_shifted_per_100", "event_requests_per_100", "lost_sales_per_event"];
    const read = readCases(columns, { a: [4, 3, 2, 1, 0.25, 6], b: [4, 3, 2, 1, 0.3, 6], c: [1] }, 4);
    expect(read).toEqual({ a: { orders: 4, lots: 3, ordersMoved: 2, lotsMoved: 1, eventRequests: 1, skippedSales: 6 } });
    const study = readStudy({ rows: [{ logins: 100, events_4wk: 1 }], caseColumns: columns, cases: { a: [4, 3, 2, 1, 0.25, 6] }, fees: { shared_order: 5, auction: 6, parade: 70 }, assumptions: { lotFee: 8 } } as never);
    expect(study.assumptions).toEqual({ weeks: 4, orderFee: 5, lotFee: 8, eventFee: 70 });
    expect(study.cases.get("a")?.eventRequests).toBe(1);
    expect(readCases(["something else"], { a: [1] }, 4)).toEqual({});
  });
});

it("writes numbers for people", () => {
  expect([coin(-2), coin(9_999), coin(18_200, true), coin(0, true), coin(12.5)]).toEqual(["−2c", "9,999c", "+1.82 gold", "0c", "12.5c"]);
});

it("exports files that open safely and hold every assumption", () => {
  const csv = toCsv('=HYPERLINK("x")', DEFAULTS), lines = csv.split("\r\n");
  expect(lines[1]).toMatch(/^"'=HYPERLINK\(""x""\)",100,4,/);
  for (const f of FIELDS) expect(csv).toContain(f.label);
  const json = JSON.parse(toJson("a", DEFAULTS, 100, "r1"));
  expect(json.assumptions).toEqual(DEFAULTS);
  expect(json.results).toHaveLength(6);
});
