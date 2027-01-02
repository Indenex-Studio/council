// Generated test data. Nothing here comes from a real project, account or computer.
// Every project's text carries its own marker (‹p0›, ‹p1› …), so a harness that sees two markers in
// one place has caught a leak without knowing how the page is built.

const HOUR = 3_600_000;
export const T0 = Date.UTC(2026, 0, 15, 12, 0, 0);
export const marker = id => `‹${id}›`;
export const MARKERS = /‹p\d+›/g;

const LONG = "Replace the generated shoreline atlas with one that keeps every reef name readable at the smallest map size " +
  "and still fits beside the tide table when both titles wrap";
const UNBROKEN = "src/generated/shoreline/atlas_with_an_unbroken_identifier_that_never_offers_a_place_to_wrap_because_it_has_no_spaces.rs";

/** What each project is there to exercise. */
export const PROJECTS = [
  { id: "p0", name: "Atlas", history: 400, live: true },
  { id: "p1", name: "Beacon", history: 400, live: true },
  { id: "p2", name: "Generated shoreline atlas with every reef name readable at the smallest map size", history: 60, longTitles: true },
  { id: "p3", name: "Dune", history: 0 },
  { id: "p4", name: "Ember", history: 60, workers: true, approvals: true },
  { id: "p5", name: "Fjord", history: 60, media: true },
];

export const projectName = p => `${p.name} ${marker(p.id)}`;

const TOOLS = {
  mcp_off: [], account_connectors: false, codex_browser: false, codex_computer_use: false, coordinator_approves: false,
  repo_settings: false, cloud_default: false, claude_cloud_default: false, codex_cloud_env: "", knowledge_paths: [],
  player_reports: { enabled: false, title_prefix: "", label: "", at_once: 2, per_day: 10, merge_without_asking: false },
};

const ACCOUNTS = [
  { id: "a1", kind: "claude", name: "Test Claude", folder: null },
  { id: "a2", kind: "codex", name: "Test Codex", folder: null },
];

export function settings() {
  return {
    claude_path: "", codex_path: "", max_workers: 4, command_allowlist: ["cargo test"], theme: "system", theme_light: "paper",
    theme_dark: "navy", github_enabled: true, notifications: false, claude_branch_pattern: "claude/{ticket}-{slug}",
    codex_branch_pattern: "codex/{ticket}-{slug}", claude_model: "", codex_model: "", user_name: "Tester", mcp_servers: [],
    gh_path: "", github_confirm_writes: true, copy_unapproved_work: true, auto_update: false, allowed_sites: [], remote_enabled: false, remote_port: 1,
    remote_public_host: "", coordinator_rules: "", worker_rules: "", reviewer_rules: "", visual_rules: "", heartbeat_minutes: 5,
    stall_minutes: 20, worktree_keep_days: 3, resume_after_restart: false, autonomous_handoffs: true, cloud_first: false, cloud_overflow: false,
    cloud_overflow_limit: 2, cloud_task_limit: 12, settings_version: 2, adaptive_routing: true, parking_auto: true, index_auto: true,
    font: "lexend", text_size: 16, ui_zoom: 100, chunked_replies: true, coordinator_delegates: true, web_research: true,
    auto_approve: "all", devices: [], default_device: "", visual_device: "", runner_units: [], backup_repo: "", backup_hours: 24,
    backup_media: false, sync: false, device_name: "",
  };
}

const thread = (over, now) => ({
  cloud_monitor: null, cloud_status: null, number: 0, task: "Generated task", backend: "claude", account_id: "a1", model: null,
  profile: "edit_in_worktree", status: "idle", generation: 1, session_id: "test-session", worktree_path: null, branch: null, base: "main",
  issue: null, pr_url: null, started_at: null, updated_at: now, last_activity: null, created_by: "user", error: null, plan: null,
  extra_allow: [], kind: "worker", visual: false, cloud: false, cloud_env: null, ...over,
});

const PARAGRAPH = "The survey keeps its original order and each reef is checked against the tide table before the next one starts. ";

/** One message. Lengths and kinds repeat in a fixed cycle, so any two runs scroll through the same thing. */
function item(threadId, project, n, at) {
  const mk = marker(project.id);
  const base = { id: `${threadId}-i${n}`, thread_id: threadId, data: null, status: null, ref: null, created_at: at };
  switch (n % 6) {
    case 0: return { ...base, kind: "user", label: "Tester", text: `Question ${n} ${mk}. Is the next section ready?` };
    case 1: case 2: return { ...base, kind: "tool", label: "command", text: `cargo test section_${n} # ${mk}`, status: "ok",
      data: { input: { command: `cargo test section_${n}` }, output: `ok ${mk}` } };
    case 3: return { ...base, kind: "assistant", label: "Test Claude", text: `**Answer ${n}** ${mk}\n\n${PARAGRAPH.repeat(1 + n % 4)}\n\n- first check\n- second check\n\n` +
      (n % 4 === 3 ? "```rust\nfn section_" + n + "() -> usize {\n    " + n + "\n}\n```\n" : `See \`section_${n}\`.`) };
    case 4: return { ...base, kind: "note", label: "Council", text: `[Council] Section ${n} saved ${mk}` };
    default: return { ...base, kind: "assistant", label: "Test Claude", text: `Short answer ${n} ${mk}.` };
  }
}

const STATUSES = ["queued", "queued", "queued", "working", "idle", "done", "done", "failed", "stopped", "usage_limit"];

/** @param queue workers in the big project (p4). */
export function generate({ now = T0, queue = 300 } = {}) {
  const projects = [], threads = [], items = {}, decisions = [], visuals = [];
  for (const p of PROJECTS) {
    const mk = marker(p.id);
    projects.push({
      id: p.id, name: projectName(p), short: p.id, instructions: "", repo_path: "/tmp/generated/" + p.id, base_branch: "main",
      github_repo: "example-owner/" + p.id, coordinator_backend: "claude", coordinator_account_id: "a1", default_worker_accounts: ["a1"],
      worker_tools: TOOLS, coordinator_prompt: "", coordinator_rules: "", reviewer_account_id: "a2", both_reply: false,
      board: "example-owner/1", created_at: 0, updated_at: 0,
    });
    for (const kind of ["coordinator", "reviewer"]) {
      const id = p.id + (kind === "coordinator" ? "-c" : "-r");
      threads.push(thread({ id, project_id: p.id, kind, title: kind, backend: kind === "reviewer" ? "codex" : "claude",
        account_id: kind === "reviewer" ? "a2" : "a1", profile: "read_only",
        status: p.live && kind === "coordinator" ? "working" : "idle" }, now));
      items[id] = [];
    }
    items[p.id + "-c"] = Array.from({ length: p.history }, (_, n) => item(p.id + "-c", p, n, now - (p.history - n) * 60_000));

    const count = p.workers ? queue : 4;
    for (let n = 1; n <= count; n++) {
      const id = `${p.id}-w${n}`;
      const waiting = p.approvals && n <= 6;
      const status = waiting ? "waiting_for_you" : p.workers ? STATUSES[n % STATUSES.length] : ["working", "working", "idle", "queued"][n - 1];
      const title = p.longTitles ? (n % 2 ? `${LONG} ${n}` : UNBROKEN) : `Section ${n} ${mk}`;
      threads.push(thread({
        id, project_id: p.id, number: n, title: p.longTitles ? `${title} ${mk}` : title, status, branch: `claude/${p.id}-t${n}`,
        worktree_path: `/tmp/generated/${id}`, started_at: status === "queued" ? null : now - n * 60_000, updated_at: now - n * 1000,
        last_activity: waiting ? "Waiting for you" : status === "working" ? `cargo test section_${n}` : null,
      }, now));
      items[id] = p.workers && n > 12 ? [] : Array.from({ length: p.workers ? 8 : 90 }, (_, k) => item(id, p, k, now - (90 - k) * 30_000));
      if (waiting) items[id].push({
        id: `${id}-ask`, thread_id: id, kind: "approval", label: "Bash", text: `Run the full checks ${mk}`, status: "open", ref: null, created_at: now - 1000,
        data: { tool: "Bash", input: { command: `./checks.sh --section ${n}` } },
      });
    }
    if (p.id === "p1") for (const [n, status, commit] of [[1, "failed", "aaaa1111"], [2, "stale", "bbbb2222"], [3, "passed", "cccc3333"]]) items[p.id + "-w2"].push({
      id: `${p.id}-review${n}`, thread_id: p.id + "-w2", kind: "review", label: "Test Codex", text: `Review ${n} ${mk}`, status,
      data: { commit: commit + "0".repeat(32) }, ref: null, created_at: now - 100 + n });
    if (p.approvals) decisions.push({ id: p.id + "-d1", project_id: p.id, thread_id: p.id + "-c", asked_by: "Coordinator",
      question: `Which order should the sections use? ${mk}`, options: ["By name", "By depth"], recommended: 0, answer: null, ts: now });
    if (p.media) for (const [n, mime, state] of [[1, "image/png", "ok"], [2, "image/png", "missing"], [3, "video/webm", "missing"], [4, "model/gltf-binary", "missing"]]) {
      const id = `00000000-0000-4000-8000-00000000000${n}`;
      visuals.push({ id, project_id: p.id, thread_id: p.id + "-w1", kind: "progress", caption: `Frame ${n} ${mk}`, file: `${n}`, mime,
        by_label: "Section 1", by_backend: "claude", status: "new", feedback: null, created_at: now - n * HOUR, state });
      items[p.id + "-w1"].push({ id: `${p.id}-v${n}`, thread_id: p.id + "-w1", kind: "image", label: "Test Claude", text: `Frame ${n} ${mk}`,
        data: { visual: id, kind: "progress", mime }, status: "new", ref: null, created_at: now - 500 + n });
    }
  }
  const chats = [
    { id: "ask1", association_generation: 0, project_id: null, kind: "ask", title: "A general question", created_at: now - HOUR, updated_at: now - HOUR },
    ...PROJECTS.map(p => ({ id: p.id + "-g", association_generation: 1, project_id: p.id, kind: "group", title: `${projectName(p)}: Compare`, created_at: now - HOUR, updated_at: now - HOUR })),
  ];
  return { now, projects, threads, items, decisions, visuals, chats, accounts: ACCOUNTS, settings: settings() };
}
