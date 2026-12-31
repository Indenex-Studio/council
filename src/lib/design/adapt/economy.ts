// Weekly rows of an economy study: one per (logins, mix, scenario), from CSV or JSON.
import { parseCsv } from "../../csv";
import { isObject, own, safeKey, type Problems } from "./check";

type Row = Record<string, string | number>;
const KEYS = ["logins", "mix", "scenario"];
const MAX_ROWS = 20_000, MAX_COLUMNS = 100;
const NUMBER = /^-?(0|[1-9]\d*)(\.\d+)?(e[+-]?\d+)?$/i;

export const isEconomy = (columns: string[]) => KEYS.every(k => columns.includes(k));
const cell = (v: unknown): string | number | undefined => {
  if (typeof v === "number") return Number.isFinite(v) ? v : undefined;
  if (typeof v !== "string") return undefined;
  const s = v.trim();
  return NUMBER.test(s) && Number.isFinite(Number(s)) ? Number(s) : s.slice(0, 500);
};

export class Economy {
  readonly rows: Row[] = [];
  study: Record<string, unknown> = {};
  private seen = new Map<string, Row>();
  constructor(private problems: Problems) {}

  /** What a study says about its own assumptions. A file of its own may add what the one with the rows leaves out. */
  describe(data: Record<string, unknown>) {
    for (const [from, to] of [["assumptions", "assumptions"], ["mixes", "mixes"], ["cases", "cases"], ["case_columns", "caseColumns"], ["fee_c", "fees"]]) {
      const v = own(data, from);
      if (v && typeof v === "object" && !(to in this.study)) this.study[to] = v;
    }
  }

  add(path: string, columns: string[], values: (column: string, i: number) => unknown, name: string) {
    const row: Row = {};
    for (let i = 0; i < Math.min(columns.length, MAX_COLUMNS); i++) {
      if (!safeKey(columns[i])) continue;
      const v = cell(values(columns[i], i));
      if (v !== undefined) row[columns[i]] = v;
    }
    if (typeof row.logins !== "number" || !row.mix || !row.scenario) return this.problems.add(path, "Economy rows without logins, mix or scenario were left out", name);
    const key = JSON.stringify([row.logins, row.mix, row.scenario]), known = this.seen.get(key);
    if (known) {
      // The same study often comes as CSV and as JSON. Only a difference is worth a word.
      if (Object.keys(row).some(k => k in known && known[k] !== row[k])) this.problems.add(path, "Economy rows that differ from an earlier row for the same case were left out", `${row.logins}, ${row.mix}, ${row.scenario}`);
      else for (const k of Object.keys(row)) if (!(k in known)) known[k] = row[k];
      return;
    }
    if (this.rows.length >= MAX_ROWS) return this.problems.add(path, `Only the first ${MAX_ROWS} economy rows are kept`);
    this.seen.set(key, row);
    this.rows.push(row);
  }
  json(path: string, rows: unknown[]) {
    rows.forEach((r, i) => {
      if (isObject(r)) this.add(path, Object.keys(r), c => own(r, c), "row " + (i + 1));
      else this.problems.add(path, "Economy rows without logins, mix or scenario were left out", "row " + (i + 1));
    });
  }
  csv(path: string, source: string) {
    const table = parseCsv(source.replace(/^\uFEFF/, ""), MAX_ROWS + 1);
    const columns = (table[0] ?? []).map(c => c.trim());
    if (!isEconomy(columns)) return this.problems.add(path, "Council doesn't know what this table is. It reads economy studies with the columns logins, mix and scenario");
    for (let i = 1; i < table.length; i++) {
      if (table[i].length === 1 && !table[i][0].trim()) continue;
      if (table[i].length !== columns.length) this.problems.add(path, "Rows with a different number of columns were left out", "line " + (i + 1));
      else this.add(path, columns, (_, c) => table[i][c], "line " + (i + 1));
    }
  }
}
