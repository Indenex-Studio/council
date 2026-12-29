// What a slice of the redesign may change, and the comparison that holds it to that.
//
// Without a slice, nothing may get worse: every check that passes on production still passes, and no
// view asks for more than it does today. A slice that needs otherwise names it here, with the reason,
// in the same pull request. The reviewer reads the reason; the runner refuses everything else.
//
//   reads: { "scenario": { "step": { command: extra } } }   more calls than production makes
//          (files fetched count here too, as "file .js": extra)
//   unread: { "scenario": { "step": { command: "why" } } }  a read that production makes and the slice doesn't
//   gone:  { "scenario": { "check": "why" } }               a check that no longer means anything
//
// A check that already fails on production records how badly, thing by thing (`at`: name → amount, more is
// worse). It may stay as bad. It may not get worse, and it may not start failing for something else.
//
// Nothing can excuse a check about starting, approving, sending, leaking or reaching outside.

const BOTH = { design_plan: 1, project_delivery: 1 }, FIVE = { design_plan: 5, project_delivery: 5 };
const OPENS = { "cold project": BOTH, "cold other project": BOTH, "warm project": BOTH, "warm other project": BOTH };
const MANY = { "open a project with 300 workers": BOTH, "100 workers change at once": BOTH };
const FEATURE_READS = {
  "every view on a phone": { "project chat": BOTH },
  "switch projects midstream": { "five switches before any answer": FIVE }, "switch projects midstream on a phone": { "five switches before any answer": FIVE },
  "reconnect": { "after a short gap": BOTH }, "reconnect on a phone": { "after a short gap": BOTH },
  "300 workers": MANY, "300 workers on a phone": MANY,
  "cold and warm on the desktop": OPENS, "cold and warm on a phone": OPENS,
};

/** Run these by hand while working on a slice. The whole set still has to pass before review. */
export const SLICES = {
  command: { covers: "Three-column project chat", scenarios: ["every view", "switch projects", "sending", "keyboard", "layout", "300 workers"], reads: {}, unread: {}, gone: {} },
  focus: { covers: "The same conversation without the rails", scenarios: ["switch projects", "sending", "reconnect", "keyboard", "layout"], reads: {}, unread: {}, gone: {} },
  workers: { covers: "Workers, queue, confirmed and unconfirmed activity", scenarios: ["300 workers", "switch workers", "left alone", "hidden window", "requests"], reads: {}, unread: {}, gone: {} },
  review: { covers: "Findings, checks and decisions tied to a revision", scenarios: ["requests and reviews", "switch workers", "media"], reads: {}, unread: {}, gone: {} },
  look: { covers: "Linen, Driftwood, type and spacing", scenarios: ["preferences", "layout", "keyboard"], reads: {}, unread: {}, gone: {} },
  overview: { covers: "Operations, Map, Timeline and Monitor", scenarios: ["every view", "left alone", "hidden window", "300 workers"],
    // Deliverables, which production doesn't have, read with the dashboard above them: once on opening, then every
    // five seconds while Orchestration is on screen. They stop with it, also while the window is hidden.
    reads: {
      "every view on the desktop": { orchestration: { project_delivery: 1 } },
      "hidden window": { "Orchestration open for 1 min": { project_delivery: 12 } },
      "left alone": { Orchestration: { project_delivery: 1 } },
    }, unread: {}, gone: {} },
  features: { covers: "The feature list in the rail, and only running work on the right", scenarios: ["every view", "switch projects", "reconnect", "300 workers", "cold and warm"],
    // The rail lists features, so it reads the plan board (Council's own copy; GitHub is asked only when there is none yet) and the deliverables: once when a project
    // opens, and once for any number of worker changes together. Nothing asks for them on a timer.
    reads: { ...FEATURE_READS,
      // As in `overview`, which has landed since the baseline was recorded.
      "every view on the desktop": { "project chat": BOTH, orchestration: { project_delivery: 1 } },
      "hidden window": { "Orchestration open for 1 min": { project_delivery: 12 } },
      "left alone": { Orchestration: { project_delivery: 1 } },
    }, unread: {}, gone: {} },
  media: { covers: "Bookmarks, visual comparison and annotation", scenarios: ["media", "every view", "switch projects"], reads: {}, unread: {}, gone: {} },
};

const FIRM = /starts, approves and changes nothing|does only what was asked|reaches nothing outside|never mixes two projects|ran to the end|answers that one request|sends the message once|with its own picture|still has its own picture|takes none along|is saved once/;

/** What a failing check now fails for that it didn't before, or fails for by more. */
function grown(before, after) {
  if (!before !== !after) return ["how badly it fails is no longer recorded the same way"];
  return Object.entries(after ?? {}).filter(([k, n]) => n > (before[k] ?? 0)).map(([k, n]) => `${k}: ${before[k] ?? 0} → ${n}`);
}

/** Where production in this browser isn't what baseline.json says: for the reader, not a verdict. */
export function shifted(recorded, now) {
  const all = [];
  for (const [name, { reads }] of Object.entries(now)) for (const [step, counts] of Object.entries(reads)) {
    const was = recorded.scenarios[name]?.reads[step];
    if (was && JSON.stringify(was) !== JSON.stringify(counts)) all.push(`${name} › reads for "${step}": ${JSON.stringify(was)} → ${JSON.stringify(counts)}`);
  }
  for (const [name, { checks }] of Object.entries(now)) for (const [id, c] of Object.entries(checks)) {
    const was = recorded.scenarios[name]?.checks[id];
    if (was && (was.ok !== c.ok || JSON.stringify(was.at) !== JSON.stringify(c.at))) all.push(`${name} › ${id}: ${was.ok ? "passes" : JSON.stringify(was.at ?? "fails")} → ${c.ok ? "passes" : JSON.stringify(c.at ?? "fails")}`);
  }
  return all;
}

/**
 * @param production how production did just now, in the same browser as `result`. Browsers draw text a little
 *   differently and fetch files of their own, so a number is only ever compared with one from the same browser.
 * @param recorded baseline.json. It says what production is known to do. A check that it calls passed may fail on
 *   production here only by an amount (`at`), which is what a browser can shift. Any other means that the harness
 *   no longer drives production, and then nothing here is compared with anything.
 *   It also says what is measured: a check, step or read that both of today's runs leave out is still missing.
 *   Reads don't depend on the browser, so they are held to its numbers.
 * @param whole every scenario was meant to run, so one that didn't is missing too.
 */
export function compare(production, result, slice, recorded = production, whole = false) {
  const allowed = slice ? SLICES[slice] : { reads: {}, unread: {}, gone: {} };
  if (!allowed) throw new Error(`No slice called ${slice}. There are: ${Object.keys(SLICES).join(", ")}`);
  const worse = [], better = [], open = [], fresh = [], allowedNotes = [];
  let passed = 0;
  if (whole) for (const name of Object.keys(recorded.scenarios)) if (!result[name]) worse.push(`${name}: no longer run`);
  for (const [name, now] of Object.entries(result)) {
    const was = production.scenarios[name] ?? { checks: {}, reads: {} }, record = recorded.scenarios[name], known = record?.checks ?? {};
    const reads = { ...was.reads, ...record?.reads }, fileSteps = new Set([...Object.keys(was.files ?? {}), ...record?.fileSteps ?? []]);
    for (const id of new Set([...Object.keys(known), ...Object.keys(was.checks), ...Object.keys(now.checks)])) {
      const before = was.checks[id], after = now.checks[id], at = `${name} › ${id}`;
      const why = allowed.gone[name]?.[id];
      if (after?.ok) {
        passed++;
        if (before && !before.ok) better.push(at);
        else if (!before && !known[id]) fresh.push(at);
      } else if (why && !after && !FIRM.test(id)) allowedNotes.push(`${at}: gone. ${why}`);
      else if (!after) worse.push(`${at}: no longer checked`);
      else if (before && !before.ok && !FIRM.test(id) && known[id] && (!known[id].ok || before.at)) {
        const more = grown(before.at, after.at);
        if (more.length) worse.push(`${at}: worse than it already was\n      ${more.join("\n      ")}`);
        else open.push(at);
      }
      else worse.push(`${at}\n      ${JSON.stringify(after.detail)?.slice(0, 600)}`);
    }
    for (const [step, files] of Object.entries(now.files ?? {})) for (const kind of new Set([...Object.keys(files), ...Object.keys(was.files?.[step] ?? {})])) {
      const before = was.files?.[step]?.[kind] ?? 0, count = files[kind] ?? 0, line = `${name} › ${step}: ${kind} ${before} → ${count}`;
      if (count > before + (allowed.reads[name]?.[step]?.[kind] ?? 0)) worse.push(line);
      else if (count > before) allowedNotes.push(line);
      else if (count < before) better.push(line);
    }
    for (const step of fileSteps) if (!now.files?.[step]) worse.push(`${name} › files for "${step}" are no longer measured`);
    for (const step of new Set([...Object.keys(reads), ...Object.keys(now.reads)])) {
      if (!now.reads[step]) {
        worse.push(`${name} › reads for "${step}" are no longer measured`);
        continue;
      }
      if (!reads[step]) {
        fresh.push(`${name} › reads for "${step}"`);
        continue;
      }
      for (const [cmd, count] of Object.entries(now.reads[step])) {
        const before = reads[step][cmd] ?? 0, extra = allowed.reads[name]?.[step]?.[cmd] ?? 0;
        const line = `${name} › ${step}: ${cmd} ${before} → ${count}`;
        if (count > before + extra) worse.push(line);
        else if (count > before) allowedNotes.push(line);
      }
      for (const [cmd, before] of Object.entries(reads[step])) {
        const count = now.reads[step][cmd] ?? 0;
        const line = `${name} › ${step}: ${cmd} ${before} → ${count}`, why = allowed.unread[name]?.[step]?.[cmd];
        if (count < before && count) better.push(line);
        // A view that stops reading may be quicker, or may be showing old data. Someone has to say which.
        else if (count < before && why) allowedNotes.push(`${line}. ${why}`);
        else if (count < before) worse.push(`${line}: no longer read at all`);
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
