# Design Studio

An optional part of a project for people who make a game. Turn it on in the project's settings (Show the Design tab),
then import a folder. It shows the folder's design pages, recipes, art, studies and decisions, and links them. Its Plan tab works without
an import: see [plan-board.md](plan-board.md).

The studio's own row has Overview, Plan and Visuals, and two menus. **Game** holds Pages, Encyclopedia, Progression, Economy and
Quests. **History** holds Decisions and Delivery.

## What an import does

- Council checks the folder, shows what would change, and copies the files only after you agree. It never writes to the
  folder, never runs anything in it and never loads anything from the web for it.
- Each import is a version of its own. You can open an older one at any time. Notes, decisions, stages and presets belong to
  the project, not to a version, so they survive an update, a switch and the removal of Council's copies.
- A note or decision about a picture can be sent to the coordinator, as a message in the project chat. One that is only saved
  reaches nobody. Decisions about anything else, and notes on records, are only saved.
- Cards and lists show a small copy of a picture (`src-tauri/src/previews.rs`). Opening one loads the original.
- JSON, CSV, Markdown, pictures and videos are read. Interactive HTML and scripts are left out. Open them in a browser.
- A file that Council can't read, or only in part, is listed with a reason under **Worth a look**. The rest is still imported.

## Files that Council understands

Files are recognised by what is in them. Names and folders are up to you.

### Records (JSON)

```json
{
  "schema": 1,
  "project": "Reedmere",
  "revision": "v3",
  "records": [
    { "id": "eel", "kind": "monster", "title": "Glass eel" },
    { "id": "scale", "kind": "material", "title": "Eel scale", "rarity": "rare", "weight": null },
    { "id": "r-hook", "kind": "recipe", "title": "Carve a hook", "profession": "Carving", "rank": 4, "state": "proposal",
      "needs": [{ "name": "Eel scale", "record": "scale", "count": 2, "qualityWeight": 1 }], "yield": 1 },
    { "id": "hook", "kind": "item", "title": "Scale hook", "media": ["art/hook-v2.webp"] }
  ],
  "edges": [["eel", "drops", "scale"], { "from": "r-hook", "rel": "makes", "to": "hook", "count": 1 }],
  "decisions": [{ "id": "d1", "record": "hook", "scope": "concept", "verdict": "revise", "reason": "Make it thinner." }],
  "delivery": [{ "record": "hook", "url": "https://github.com/example/reedmere/pull/4", "merged": true, "released": null }]
}
```

- A record needs an `id` and a `title`. `kind` is free: monster, material, component, recipe, weapon, armour, item, effect,
  profession, quest, dungeon, place, system and so on.
- Other known fields: `summary`, `state`, `location`, `owner`, `rarity`, `station`, `tool`, `minigame`, `tags`, `facts`, `missing`, `media`,
  `source`. Any other simple field becomes a fact with its own name. `null` means "known to be missing".
- `state` is `proposal`, `implemented`, `playtest` or `released`. Council never works it out from anything else.
- Links are `[from, link, to]` or objects with `count`, `basis`, `note` and `chance`. The links are `drops`, `inputTo`, `makes`,
  `refinesTo`, `hasEffect`, `usedBy`, `canBeUsedIn`, `requires`, `teaches`, `locatedIn` and `relatedTo`.
- `scope` is `concept`, `design` or `in-game`. `verdict` is `approve`, `revise`, `reject` or `defer`.
- `quests`, `ranks` and `media` can be in the same file. Their fields, and all others, are in
  [types.ts](../src/lib/design/types.ts) (`QuestGraph`, `RankRow`, `Media`).

### Process tables (JSON)

`{ "p": [...], "ranks": [...] }`, or `processes` instead of `p`:

```json
{ "id": "t.net", "name": "Knot a net", "skill": "Weaving", "rank": 2, "game": "None", "tool": "Needle", "station": "Loom",
  "needs": [["Sedge cord", 4, 2]], "result": "Net", "qty": 1 }
```

An ingredient is `[name, amount, quality weight]`. The quality weight says how much the ingredient counts for the quality. It isn't
a weight in a bag. `ranks` has one row per rank from 0: `cap`, `time`, `fatigue`, `steps`, `bowls`, `batch`, `title`.

A process isn't necessarily something to craft. Its result may be an action. Materials and results have no ID in such a table,
so their records come from the names and their links say **Name match, not confirmed**.

### Pages (Markdown)

The title is the first heading, and the system is the folder. A `README.md` is the guide of its folder and is pinned. Front matter
may state `title`, `system`, `state`, `owner` and `date`. Relative links between pages and to pictures become links in
the studio. Heading anchors are the ones GitHub makes. Exact record titles in the text become unconfirmed links, at most 60 per page.
A title of one word only counts when it is written with the same capitals. Council reads no numbers or drops out of prose.

### Economy studies (CSV or JSON rows)

One row for each `logins`, `mix` and `scenario`, with any further number columns. In JSON, the rows are a list, or in `rows`.

A JSON file may state the study's assumptions as `{ "schema": 1, "economy": { "assumptions": { "jobPay": 20, … } } }`, with the names in
`src/lib/design/economy.ts`. They fill in the simulator, which can then check itself against the rows.

### Pictures and videos

The title is the file name. The role is `concept`, unless a folder is called `screenshots`, `gameplay`, `models` or `animations`, the file name
says screenshot or gameplay, or a records file states it. `name-v1` and `name-v2` in one folder are offered for comparison.

### Catalog (JSON)

`{ "project", "snapshot": "2026-05-04", "sources": { "game": "<commit>" }, "files": [{ "path", "bytes", "sha256" }] }` gives the project's
name, the date and the commits. Records of a project with another name are left out, so that a bundled example can't mix with the game.

## Rules for the data

- **Stated, matched, forecast, proposed.** Every link and fact carries one of these. Council shows them apart and never upgrades one.
- **Nothing is filled in.** An unknown drop chance, weight or effect is shown as missing.
- **Merged isn't released.** Without a stated release, delivery reads "No release stated".
- **The first one wins.** When two records use one ID, the first stays (files in order of their path) and the other is reported.
- **Links need both ends.** A link to something that isn't in the files is dropped and reported. Circles are fine.
- **Imported text is data.** It is shown as cleaned Markdown or plain text, never as a page or a script, and never as an instruction to an agent.
