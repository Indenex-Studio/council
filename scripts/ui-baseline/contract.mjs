// What a slice of the redesign may change, and the comparison that holds it to that.
//
// Without a slice, nothing may get worse: every check that passes on production still passes, and no
// view asks for more than it does today. A slice that needs otherwise names it here, with the reason,
// in the same pull request. The reviewer reads the reason; the runner refuses everything else.
//
//   reads: { "scenario": { "step": { command: extra } } }   more calls than production makes
//   gone:  { "scenario": { "check": "why" } }               a check that no longer means anything
//
// Nothing can excuse a check about starting, approving, leaking or reaching outside.

/** Run these by hand while working on a slice. The whole set still has to pass before review. */
export const SLICES = {
  command: { covers: "Three-column project chat", scenarios: ["every view", "switch projects", "keyboard", "layout", "300 workers"], reads: {}, gone: {} },
  focus: { covers: "The same conversation without the rails", scenarios: ["switch projects", "reconnect", "keyboard", "layout"], reads: {}, gone: {} },
  workers: { covers: "Workers, queue, confirmed and unconfirmed activity", scenarios: ["300 workers", "switch workers", "left alone", "hidden window", "requests"], reads: {}, gone: {} },
  review: { covers: "Findings, checks and decisions tied to a revision", scenarios: ["requests and reviews", "switch workers", "media"], reads: {}, gone: {} },
  look: { covers: "Linen, Driftwood, type and spacing", scenarios: ["preferences", "layout", "keyboard"], reads: {}, gone: {} },
  overview: { covers: "Operations, Map, Timeline and Monitor", scenarios: ["every view", "left alone", "hidden window", "300 workers"], reads: {}, gone: {} },
  media: { covers: "Bookmarks, visual comparison and annotation", scenarios: ["media", "every view", "switch projects"], reads: {}, gone: {} },
};

const FIRM = /starts, approves and changes nothing|reaches nothing outside|never mixes two projects|ran to the end|answers that one request/;

export function compare(baseline, result, slice) {
  const allowed = slice ? SLICES[slice] : { reads: {}, gone: {} };
  if (!allowed) throw new Error(`No slice called ${slice}. There are: ${Object.keys(SLICES).join(", ")}`);
  const worse = [], better = [], open = [], fresh = [], allowedNotes = [];
  let passed = 0;
  for (const [name, now] of Object.entries(result)) {
    const was = baseline.scenarios[name] ?? { checks: {}, reads: {} };
    for (const id of new Set([...Object.keys(was.checks), ...Object.keys(now.checks)])) {
      const before = was.checks[id], after = now.checks[id], at = `${name} › ${id}`;
      const why = allowed.gone[name]?.[id];
      if (after?.ok) {
        passed++;
        if (before && !before.ok) better.push(at);
        else if (!before) fresh.push(at);
      } else if (why && !after && !FIRM.test(id)) allowedNotes.push(`${at}: gone. ${why}`);
      else if (!after) worse.push(`${at}: no longer checked`);
      else if (before && !before.ok && !FIRM.test(id)) open.push(at);
      else worse.push(`${at}\n      ${JSON.stringify(after.detail)?.slice(0, 600)}`);
    }
    for (const step of new Set([...Object.keys(was.reads), ...Object.keys(now.reads)])) {
      if (!now.reads[step]) {
        worse.push(`${name} › reads for "${step}" are no longer measured`);
        continue;
      }
      if (!was.reads[step]) {
        fresh.push(`${name} › reads for "${step}"`);
        continue;
      }
      for (const [cmd, count] of Object.entries(now.reads[step])) {
        const before = was.reads[step][cmd] ?? 0, extra = allowed.reads[name]?.[step]?.[cmd] ?? 0;
        const line = `${name} › ${step}: ${cmd} ${before} → ${count}`;
        if (count > before + extra) worse.push(line);
        else if (count > before) allowedNotes.push(line);
      }
      for (const [cmd, before] of Object.entries(was.reads[step])) {
        const count = now.reads[step][cmd] ?? 0;
        if (count < before) better.push(`${name} › ${step}: ${cmd} ${before} → ${count}`);
      }
    }
  }
  const list = (title, lines) => lines.length ? `\n${title} (${lines.length})\n${lines.map(l => "  - " + l).join("\n")}` : "";
  return {
    ok: !worse.length, worse, better, open, fresh, allowed: allowedNotes,
    text: `${worse.length ? "WORSE THAN PRODUCTION" : "No worse than production"}: ${passed} checks pass, ${open.length} already failed on production, ${worse.length} worse` +
      list("Worse", worse) + list(`Allowed by slice ${slice}`, allowedNotes) + list("Better", better) + list("Failing on production too", open) + list("Not in the baseline", fresh),
  };
}
