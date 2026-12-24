//! A generic Claude `opus` choice names the standard Opus exactly, from the selection through
//! to the CLI arguments. Nothing here makes the model available on an account.
use super::*;
use crate::backends::{claude, LaunchSpec};

const OPUS: &str = STANDARD_OPUS;

fn with_claude_model(st: &AppState, model: &str) {
    st.settings.write().unwrap().claude_model = model.into();
}

fn args(spec: &LaunchSpec) -> Vec<String> {
    claude::plan(spec).args_str()
}

fn after<'a>(a: &'a [String], flag: &str) -> Option<&'a str> {
    a.iter().position(|x| x == flag).map(|i| a[i + 1].as_str())
}

fn catalog_row(st: &AppState, a: &Account, id: &str, extra: Value) {
    let mut row = json!({"id":id,"account_id":a.id,"provider":a.kind.as_str(),"source":"claude:init","account_available":true,
        "verified":true,"billing":"unknown","efforts":["medium","high"],"speeds":["standard"],"capabilities":["coding"]});
    row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    st.store
        .conn()
        .execute("INSERT OR REPLACE INTO orchestration_models VALUES(?,?,?)", params![a.id, id, row.to_string()])
        .unwrap();
}

fn request(p: &str, a: &Account, model: Option<&str>) -> projects::NewThread {
    projects::NewThread {
        project_id: p.into(),
        title: "job".into(),
        task: "wire objective".into(),
        account_id: a.id.clone(),
        profile: "read_only".into(),
        model: model.map(String::from),
        created_by: "user".into(),
        issue: None,
        visual: false,
        cloud: false,
        device: None,
        start_from: None,
    }
}

#[test]
fn only_the_generic_opus_choice_is_resolved() {
    assert_eq!(OPUS, "claude-opus-5-6");
    for (given, want) in [("opus", OPUS.to_string()), ("Opus", OPUS.to_string()), (" OPUS ", OPUS.to_string()),
        ("opus[1m]", format!("{OPUS}[1m]")), ("Opus[1M]", format!("{OPUS}[1m]"))] {
        assert_eq!(standard_model(given), Some(want), "{given}");
    }
    // Exact IDs (older pins included), other families and the CLI's other aliases stay as given.
    for kept in ["", OPUS, "claude-opus-5-6[1m]", "claude-opus-5-5", "claude-opus-5-5[1m]", "claude-opus-4-1", "opusplan",
        "sonnet", "sonnet[1m]", "haiku", "claude-sonnet-5-5", "default", "best", "opus-5-5", "gpt-opus"] {
        assert_eq!(standard_model(kept), None, "{kept}");
    }
    assert_eq!(standard_for(BackendKind::Claude, Some("opus".into())).as_deref(), Some(OPUS));
    assert_eq!(standard_for(BackendKind::Claude, Some("claude-opus-5-5".into())).as_deref(), Some("claude-opus-5-5"));
    assert_eq!(standard_for(BackendKind::Codex, Some("opus".into())).as_deref(), Some("opus"));
    assert_eq!(standard_for(BackendKind::Claude, None), None);

    let named = |v: Value| standard_request(&v)["model"].clone();
    assert_eq!(named(json!({"title":"t","model":"opus"})), OPUS);
    assert_eq!(named(json!({"backend":"claude","model":"opus[1m]"})), format!("{OPUS}[1m]"));
    assert_eq!(named(json!({"backend":"codex","model":"opus"})), "opus");
    assert_eq!(named(json!({"provider":"codex","model":"opus"})), "opus");
    assert_eq!(named(json!({"model":"claude-opus-5-5"})), "claude-opus-5-5");
    assert!(named(json!({"title":"t"})).is_null());
    let whole = json!({"title":"t","task":"x","effort":"high","pinned":true,"model":"sonnet"});
    assert_eq!(standard_request(&whole), whole);
}

#[test]
fn settings_default_resolves_and_everything_else_is_preserved() {
    let (st, _, p, _, b) = fixture();
    let pick = |explicit: Option<&str>| launch(&st.store, &st.settings(), &b, Some(&p), None, explicit, None);
    // Unspecified stays the CLI's own default: no model and no effort are requested.
    let default = pick(None).unwrap();
    assert!(default.model.is_none() && default.effort.is_none());

    with_claude_model(&st, "opus");
    let choice = pick(None).unwrap();
    assert_eq!(choice.model.as_deref(), Some(OPUS));
    assert!(choice.effort.is_none());
    with_claude_model(&st, "Opus[1m]");
    assert_eq!(pick(None).unwrap().model, Some(format!("{OPUS}[1m]")));
    for kept in ["claude-opus-5-5", "claude-opus-5-5[1m]", "sonnet", "haiku", "opusplan", "claude-sonnet-5-5"] {
        with_claude_model(&st, kept);
        assert_eq!(pick(None).unwrap().model.as_deref(), Some(kept));
    }
    // Codex has no generic Opus. Its setting is passed on verbatim.
    let s: Settings = toml::from_str("codex_model='opus'").unwrap();
    assert_eq!(resolve(&st.store, &s, BackendKind::Codex, None, None, None, None).unwrap().model.as_deref(), Some("opus"));

    // An effort set by policy still applies next to the resolved model.
    with_claude_model(&st, "opus");
    let effort = json!({"scope":"provider","provider":"claude","policy":{"effort":"high"}});
    let s = st.settings();
    let layered = resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&effort)).unwrap();
    assert_eq!((layered.model.as_deref(), layered.effort.as_deref()), (Some(OPUS), Some("high")));
    // A denial of the exact ID also denies the generic choice instead of launching another model.
    let denied = json!({"scope":"provider","provider":"claude","policy":{"denied":[OPUS]}});
    let e = resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&denied)).unwrap_err();
    assert_eq!(e.to_string(), "Model denied");
    with_claude_model(&st, "claude-opus-5-5");
    let s = st.settings();
    assert_eq!(resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&denied)).unwrap().model.as_deref(),
        Some("claude-opus-5-5"));
}

#[test]
fn a_started_agent_keeps_its_recorded_opus_request() {
    let (st, _, p, _, b) = fixture();
    with_claude_model(&st, "opus");
    for stored in ["opus", "claude-opus-5-5", "sonnet"] {
        let t = st.store.create_thread(&p, "old", "task", "claude", &b.id, Some(stored), "read_only", "user").unwrap();
        st.store.set_thread_session(&t.id, Some("earlier-session")).unwrap();
        events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), Some(stored), None).unwrap();
        let t = st.store.thread(&t.id).unwrap();
        for _ in 0..2 {
            let choice = launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).unwrap();
            assert_eq!(choice.model.as_deref(), Some(stored));
            events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), choice.model.as_deref(), None).unwrap();
        }
        assert_eq!(st.store.thread(&t.id).unwrap().model.as_deref(), Some(stored), "history is not rewritten");
        let mixed: Option<bool> = st.store.conn()
            .query_row("SELECT json_extract(body,'$.mixed') FROM orchestration_runs WHERE id=?", [&t.id], |r| r.get(0)).unwrap();
        assert_eq!(mixed, None);
    }
}

#[test]
fn availability_is_never_invented_for_the_standard_opus() {
    let (st, _, p, _, b) = fixture();
    // A new explicit choice needs the exact ID confirmed for this account, as any exact ID does.
    for model in ["opus", OPUS] {
        let e = projects::prepare_thread(&st, &request(&p, &b, Some(model)), json!({})).unwrap_err().to_string();
        assert!(e.contains("Routing blocked"), "{model}: {e}");
    }
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());
    // Seen on the account but not confirmed as included: still blocked.
    catalog_row(&st, &b, OPUS, json!({}));
    assert!(projects::prepare_thread(&st, &request(&p, &b, Some("opus")), json!({})).is_err());
    // An older Opus being confirmed does not stand in for 5.6, and 5.6 does not replace it.
    catalog_row(&st, &b, "claude-opus-5-5", json!({}));
    fake_proof(&st, &b, "claude-opus-5-5");
    assert!(projects::prepare_thread(&st, &request(&p, &b, Some("opus")), json!({})).is_err());
    let old = projects::prepare_thread(&st, &request(&p, &b, Some("claude-opus-5-5")), json!({})).unwrap();
    assert_eq!(old.model.as_deref(), Some("claude-opus-5-5"));
    let choice = launch(&st.store, &st.settings(), &b, Some(&p), Some(&old.id), old.model.as_deref(), None).unwrap();
    assert_eq!(choice.model.as_deref(), Some("claude-opus-5-5"));

    // Confirmed: both spellings start a thread that stores and launches the exact ID.
    fake_proof(&st, &b, OPUS);
    for model in ["opus", OPUS] {
        let t = projects::prepare_thread(&st, &request(&p, &b, Some(model)), json!({})).unwrap();
        assert_eq!(t.model.as_deref(), Some(OPUS));
        let choice = launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).unwrap();
        assert_eq!(choice.model.as_deref(), Some(OPUS));
    }
    // A coordinator's request pins the exact ID, never the alias.
    let mut n = request(&p, &b, Some("opus"));
    n.created_by = "coordinator".into();
    let t = projects::prepare_thread(&st, &n, json!({"model":"opus","pinned":true})).unwrap();
    let saved = ipc::get_state(&st, json!({"scope":"agent","thread_id":t.id})).unwrap();
    assert_eq!(saved["policy"]["model"], OPUS);
    assert_eq!(t.model.as_deref(), Some(OPUS));

    // A denial or a paid flag on the exact ID stops the generic settings default too.
    with_claude_model(&st, "opus");
    let pick = || launch(&st.store, &st.settings(), &b, Some(&p), None, None, None);
    assert_eq!(pick().unwrap().model.as_deref(), Some(OPUS));
    catalog_row(&st, &b, OPUS, json!({"requires_extra_usage":true}));
    assert_eq!(pick().unwrap_err().to_string(), "Model unavailable on this account");
    catalog_row(&st, &b, OPUS, json!({"account_available":false}));
    assert_eq!(pick().unwrap_err().to_string(), "Model unavailable on this account");
}

#[test]
fn claude_web_never_claims_a_model() {
    let (st, _, p, _, b) = fixture();
    let web = json!({"cloud":true});
    let pick = || launch(&st.store, &st.settings(), &b, Some(&p), None, None, Some(&web));
    assert!(pick().unwrap().model.is_none(), "the web session chooses its own model");
    with_claude_model(&st, "opus");
    let e = pick().unwrap_err().to_string();
    assert!(e.contains("Claude web sessions cannot enforce model"), "{e}");
    let mut n = request(&p, &b, Some("opus"));
    n.cloud = true;
    n.profile = "edit_in_worktree".into();
    assert!(projects::prepare_thread(&st, &n, json!({})).unwrap_err().to_string().contains("web session's model"));
}

#[test]
fn a_different_opus_than_requested_is_an_error_not_a_downgrade() {
    let (st, _, _, _, b) = fixture();
    let init = |model: &str| json!({"type":"system","subtype":"init","model":model});
    let run = |requested: &str, reported: &str| {
        let g = events::begin(&st.store, "seat", None, &b, None, Some(requested), None).unwrap();
        events::observe(&st.store, "seat", g, &init(reported))
    };
    run(OPUS, OPUS).unwrap();
    assert_eq!(run(OPUS, "claude-opus-5-5").unwrap_err().to_string(), "claude reported a different model than requested");
    assert!(run(OPUS, "claude-sonnet-5-5").is_err());
    // The recorded request and the reported model stay visible after the mismatch.
    let body: String = st.store.conn().query_row("SELECT body FROM orchestration_runs WHERE id='seat'", [], |r| r.get(0)).unwrap();
    let body: Value = serde_json::from_str(&body).unwrap();
    assert_eq!((body["requested_model"].as_str(), body["confirmed_model"].as_str()), (Some(OPUS), Some("claude-sonnet-5-5")));
    // The context-size suffix is not another model, in either direction.
    run(&format!("{OPUS}[1m]"), OPUS).unwrap();
    run(OPUS, &format!("{OPUS}[1m]")).unwrap();
    assert!(run(&format!("{OPUS}[1m]"), "claude-opus-5-5[1m]").is_err());
    // An older exact pin is confirmed only by itself, and a stored alias keeps its family rule.
    run("claude-opus-5-5", "claude-opus-5-5").unwrap();
    assert!(run("claude-opus-5-5", OPUS).is_err());
    run("opus", "claude-opus-5-5").unwrap();
    assert!(run("opus", "claude-sonnet-5-5").is_err());
}

#[tokio::test]
async fn launch_arguments_name_the_exact_model() {
    let (st, _, _, _, b) = fixture();
    let cwd = || Path::new(env!("CARGO_MANIFEST_DIR")).to_owned();
    // Unspecified: no --model at all, so the CLI keeps its own default.
    let plain = args(&crate::chats::seat_spec(&st, &b, cwd()).await.unwrap());
    assert!(!plain.contains(&"--model".to_string()) && !plain.contains(&"--effort".to_string()));

    with_claude_model(&st, "opus");
    let spec = crate::chats::seat_spec(&st, &b, cwd()).await.unwrap();
    assert_eq!(spec.model.as_deref(), Some(OPUS));
    let seat = args(&spec);
    assert_eq!(after(&seat, "--model"), Some(OPUS));
    assert_eq!(seat.iter().filter(|a| *a == "--model").count(), 1);
    // Only the model argument was added to the default launch.
    let mut without = seat.clone();
    let at = without.iter().position(|a| a == "--model").unwrap();
    without.drain(at..at + 2);
    assert_eq!(without, plain);

    for (setting, want) in [("opus[1m]", "claude-opus-5-6[1m]"), ("claude-opus-5-5", "claude-opus-5-5"), ("sonnet", "sonnet")] {
        with_claude_model(&st, setting);
        let a = args(&crate::chats::seat_spec(&st, &b, cwd()).await.unwrap());
        assert_eq!(after(&a, "--model"), Some(want));
    }

    // A worker: the resolved model sits beside unchanged effort, tools and permission arguments.
    with_claude_model(&st, "opus");
    let choice = launch(&st.store, &st.settings(), &b, None, None, None, None).unwrap();
    let mut worker = LaunchSpec::chat_seat(st.settings().claude_path.into(), b.clone(), cwd());
    worker.role = crate::backends::Role::Worker;
    worker.profile = crate::backends::PermissionProfile::ReadOnly;
    let before = args(&worker);
    worker.model = choice.model;
    worker.effort = Some("high".into());
    let a = args(&worker);
    assert_eq!((after(&a, "--model"), after(&a, "--effort")), (Some(OPUS), Some("high")));
    for flag in ["--tools", "--allowedTools", "--disallowedTools", "--permission-mode", "--permission-prompts", "--permission-prompt-tool"] {
        assert_eq!(after(&a, flag), after(&before, flag), "{flag}");
    }
    assert_eq!(after(&a, "--permission-mode"), Some("default"));
    assert!(!a.iter().any(|x| x.contains("skip-permissions")));
    // Council offers a Claude worker no subagent tool, so there is no second model to choose.
    let tools = after(&a, "--tools").unwrap();
    assert!(!tools.split(',').any(|t| matches!(t, "Task" | "Agent")), "{tools}");
}

#[tokio::test]
async fn coordinator_request_for_opus_reaches_the_cli_as_the_exact_id() {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, _, b) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    st.paths.ensure().unwrap();
    let grant = Grant { owner: Owner::Coordinator, project_id: p.clone(), thread_id: "caller".into() };
    let args = json!({"title":"standard","task":"probe","backend":"claude","account":b.name,"model":"opus","effort":"high","cloud":false});
    // Not confirmed for this account: refused, and nothing is started on another model.
    let e = spawn_via_mcp(&st, &grant, args.clone()).await.unwrap_err().to_string();
    assert!(e.contains("Routing blocked"), "{e}");
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());

    catalog_row(&st, &b, OPUS, json!({}));
    fake_proof(&st, &b, OPUS);
    let reply = spawn_via_mcp(&st, &grant, args).await.unwrap();
    assert_eq!(reply["provider"], "claude", "{reply}");
    let id = reply["id"].as_str().unwrap();
    // The stand-in CLI only answers `--model claude-opus-5-6 --effort high`.
    wait_session(&st, id, "opus-session").await;
    assert_eq!(st.store.thread(id).unwrap().model.as_deref(), Some(OPUS));
    let view = ipc::get_state(&st, json!({"scope":"agent","thread_id":id})).unwrap();
    let run = &view["agents"][0];
    assert_eq!((run["requested_model"].as_str(), run["confirmed_model"].as_str()), (Some(OPUS), Some(OPUS)));
    assert_eq!(run["effort"], "high");
    assert_eq!(view["policy"]["model"], OPUS);
    projects::stop(&st, id).await.unwrap();
}

/// T495: a `[1m]` selection is the base model with a larger context. It cannot pass where the
/// base ID is paid, denied or unavailable, whichever way the selection was spelled.
#[test]
fn a_context_suffix_never_evades_a_restriction_on_its_base_id() {
    assert_eq!(context_base(BackendKind::Claude, "claude-opus-5-6[1m]"), Some(OPUS));
    assert_eq!(context_base(BackendKind::Claude, "claude-opus-5-5[1M]"), Some("claude-opus-5-5"));
    for none in [OPUS, "opus", "[1m]", "", "sonnet"] {
        assert_eq!(context_base(BackendKind::Claude, none), None, "{none}");
    }
    assert_eq!(context_base(BackendKind::Codex, "gpt[1m]"), None);

    let wide = format!("{OPUS}[1m]");
    let restrictions = [json!({"paid":true}), json!({"requires_credits":true}), json!({"extra_usage":true}),
        json!({"requires_extra_usage":true}), json!({"subscription_included":false}), json!({"account_available":false}),
        json!({"billing":"credits"}), json!({"fable":true})];

    // The settings default, generic and exact, on the legacy launch path.
    for setting in ["opus[1m]", "Opus[1M]", wide.as_str()] {
        for restriction in &restrictions {
            let (st, _, p, _, b) = fixture();
            with_claude_model(&st, setting);
            let pick = || launch(&st.store, &st.settings(), &b, Some(&p), None, None, None);
            assert_eq!(pick().unwrap().model.as_deref(), Some(wide.as_str()), "legitimate suffix is kept");
            catalog_row(&st, &b, OPUS, restriction.clone());
            assert_eq!(pick().unwrap_err().to_string(), "Model unavailable on this account", "{setting} {restriction}");
            // Conflicting evidence: an open row for the suffixed ID does not outvote the base.
            catalog_row(&st, &b, &wide, json!({}));
            fake_proof(&st, &b, &wide);
            assert!(pick().is_err(), "{setting} {restriction}");
            // The chat-seat launch builds no arguments at all.
            let seat = tokio::runtime::Runtime::new().unwrap()
                .block_on(crate::chats::seat_spec(&st, &b, Path::new(env!("CARGO_MANIFEST_DIR")).to_owned()));
            assert!(seat.is_err(), "{setting} {restriction}");
            // Lifting the base restriction restores the launch, suffix intact.
            catalog_row(&st, &b, OPUS, json!({}));
            assert_eq!(pick().unwrap().model.as_deref(), Some(wide.as_str()));
        }
        // A denial of the base ID, and still a denial of the suffixed ID itself.
        let (st, _, _, _, _) = fixture();
        with_claude_model(&st, setting);
        let s = st.settings();
        for id in [OPUS, wide.as_str()] {
            let denied = json!({"scope":"provider","provider":"claude","policy":{"denied":[id]}});
            let e = resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&denied)).unwrap_err();
            assert_eq!(e.to_string(), "Model denied", "{setting} {id}");
        }
        let other = json!({"scope":"provider","provider":"claude","policy":{"denied":["claude-opus-5-5"]}});
        assert_eq!(resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&other)).unwrap().model.as_deref(),
            Some(wide.as_str()));
    }

    // A restriction on the suffixed ID alone still applies, and leaves the base selectable.
    let (st, _, p, _, b) = fixture();
    with_claude_model(&st, "opus[1m]");
    let pick = || launch(&st.store, &st.settings(), &b, Some(&p), None, None, None);
    catalog_row(&st, &b, &wide, json!({"paid":true}));
    assert_eq!(pick().unwrap_err().to_string(), "Model unavailable on this account");
    with_claude_model(&st, "opus");
    assert_eq!(pick().unwrap().model.as_deref(), Some(OPUS));

    // Another account's restriction is not this account's, and older pins answer to their own base.
    let (st, _, p, _, b) = fixture();
    let other = st.store.add_account(BackendKind::Claude, "other", Some(Path::new("/run/media/system/NVME2TB/WAR/council-test/o"))).unwrap();
    catalog_row(&st, &other, OPUS, json!({"paid":true}));
    with_claude_model(&st, "opus[1m]");
    assert_eq!(launch(&st.store, &st.settings(), &b, Some(&p), None, None, None).unwrap().model.as_deref(), Some(wide.as_str()));
    assert!(launch(&st.store, &st.settings(), &other, Some(&p), None, None, None).is_err());
    catalog_row(&st, &b, OPUS, json!({"paid":true}));
    for kept in ["claude-opus-5-5[1m]", "claude-opus-5-5", "sonnet[1m]", "sonnet"] {
        with_claude_model(&st, kept);
        assert_eq!(launch(&st.store, &st.settings(), &b, Some(&p), None, None, None).unwrap().model.as_deref(), Some(kept));
    }
    catalog_row(&st, &b, "claude-opus-5-5", json!({"paid":true}));
    with_claude_model(&st, "claude-opus-5-5[1m]");
    assert!(launch(&st.store, &st.settings(), &b, Some(&p), None, None, None).is_err());
    // Nothing chosen: still the CLI default, whatever the catalog says.
    with_claude_model(&st, "");
    assert!(launch(&st.store, &st.settings(), &b, Some(&p), None, None, None).unwrap().model.is_none());
}

#[test]
fn a_confirmed_suffix_route_still_answers_to_its_base_id() {
    let wide = format!("{OPUS}[1m]");
    for model in ["opus[1m]", wide.as_str()] {
        let (st, _, p, _, b) = fixture();
        let start = || projects::prepare_thread(&st, &request(&p, &b, Some(model)), json!({}));
        // Unconfirmed: blocked, as any exact ID.
        assert!(start().unwrap_err().to_string().contains("Routing blocked"));
        catalog_row(&st, &b, &wide, json!({}));
        fake_proof(&st, &b, &wide);
        // Confirmed with no base evidence, or an open base row: the suffix is stored and launched.
        let t = start().unwrap();
        assert_eq!(t.model.as_deref(), Some(wide.as_str()));
        catalog_row(&st, &b, OPUS, json!({}));
        let choice = launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).unwrap();
        assert_eq!(choice.model.as_deref(), Some(wide.as_str()));
        let mut spec = LaunchSpec::chat_seat(st.settings().claude_path.into(), b.clone(), env!("CARGO_MANIFEST_DIR").into());
        spec.model = choice.model;
        assert_eq!(after(&args(&spec), "--model"), Some(wide.as_str()));

        // The base turns paid or unavailable: neither a new thread nor the prepared one launches.
        for restriction in [json!({"paid":true}), json!({"account_available":false}), json!({"requires_extra_usage":true})] {
            catalog_row(&st, &b, OPUS, restriction.clone());
            let e = start().unwrap_err().to_string();
            assert!(e.contains("Routing blocked") && e.contains("base model"), "{model} {restriction}: {e}");
            assert!(launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).is_err());
        }
        catalog_row(&st, &b, OPUS, json!({}));
        start().unwrap();
        // The base is denied by policy while the suffixed ID is not named.
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"denied":[OPUS]}})).unwrap();
        let e = start().unwrap_err().to_string();
        assert!(e.contains("Model denied"), "{model}: {e}");
        assert!(launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).is_err());
        // The suffixed ID denied by name stays denied.
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"denied":[wide]}})).unwrap();
        assert!(start().is_err());
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{}})).unwrap();
        start().unwrap();
    }
}

#[tokio::test]
async fn coordinator_request_for_wide_opus_is_refused_while_the_base_is_paid() {
    use crate::mcp::{Grant, Owner};
    let dir = tempfile::tempdir().unwrap();
    let (mut st, _, p, _, b) = fixture();
    Arc::get_mut(&mut st).unwrap().paths = Paths::under(dir.path());
    st.paths.ensure().unwrap();
    let grant = Grant { owner: Owner::Coordinator, project_id: p.clone(), thread_id: "caller".into() };
    let wide = format!("{OPUS}[1m]");
    catalog_row(&st, &b, &wide, json!({}));
    fake_proof(&st, &b, &wide);
    catalog_row(&st, &b, OPUS, json!({"paid":true}));
    for model in ["opus[1m]", wide.as_str()] {
        let args = json!({"title":"wide","task":"probe","backend":"claude","account":b.name,"model":model,"effort":"high","cloud":false});
        let e = spawn_via_mcp(&st, &grant, args).await.unwrap_err().to_string();
        assert!(e.contains("Model unavailable on this account"), "{model}: {e}");
    }
    assert!(st.store.threads(Some(&p)).unwrap().is_empty());
}

/// The route a preview shows and the route a new worker launches with, for the same request.
fn preview_and_launch(st: &Arc<AppState>, p: &str, b: &Account, model: Option<&str>) -> (Value, Result<Option<String>>) {
    let mut input = json!({"scope":"project","project_id":p,"provider":"claude","account_id":b.id});
    if let Some(m) = model {
        input["policy"] = json!({"model":m});
    }
    let preview = ipc::preview_state(st, input).unwrap();
    let launched = projects::prepare_thread(st, &request(p, b, model), json!({})).and_then(|t| {
        let choice = launch(&st.store, &st.settings(), b, Some(p), Some(&t.id), t.model.as_deref(), None)?;
        let mut spec = LaunchSpec::chat_seat(st.settings().claude_path.into(), b.clone(), env!("CARGO_MANIFEST_DIR").into());
        spec.model = choice.model;
        Ok(after(&args(&spec), "--model").map(String::from))
    });
    (preview, launched)
}

#[test]
fn preview_and_launch_agree_on_a_generic_opus_request() {
    let (st, _, p, _, b) = fixture();
    let wide = format!("{OPUS}[1m]");
    // Unconfirmed: the preview is blocked and so is the launch, for every spelling.
    for model in ["opus", "Opus", OPUS, "opus[1m]"] {
        let (preview, launched) = preview_and_launch(&st, &p, &b, Some(model));
        assert_eq!(preview["status"], "blocked", "{model}: {preview}");
        assert!(launched.is_err(), "{model}");
    }
    for id in [OPUS, wide.as_str(), "claude-opus-5-5"] {
        catalog_row(&st, &b, id, json!({}));
        fake_proof(&st, &b, id);
    }
    for (model, want) in [("opus", OPUS), ("OPUS", OPUS), (OPUS, OPUS), ("opus[1m]", wide.as_str()), (wide.as_str(), wide.as_str()),
        ("claude-opus-5-5", "claude-opus-5-5")] {
        let (preview, launched) = preview_and_launch(&st, &p, &b, Some(model));
        assert_eq!((preview["status"].as_str(), preview["model"].as_str()), (Some("selected"), Some(want)), "{model}: {preview}");
        assert_eq!(launched.unwrap().as_deref(), Some(want), "{model}");
    }
    // A base restriction blocks the generic suffix in both.
    catalog_row(&st, &b, OPUS, json!({"paid":true}));
    for model in ["opus", "opus[1m]"] {
        let (preview, launched) = preview_and_launch(&st, &p, &b, Some(model));
        assert_eq!(preview["status"], "blocked", "{model}: {preview}");
        assert!(launched.is_err(), "{model}");
    }
    let (preview, launched) = preview_and_launch(&st, &p, &b, Some("claude-opus-5-5"));
    assert_eq!(preview["model"], "claude-opus-5-5");
    assert_eq!(launched.unwrap().as_deref(), Some("claude-opus-5-5"));
}

#[test]
fn policies_and_role_defaults_naming_opus_route_as_the_standard_id() {
    let policies = [
        json!({"model":"opus"}),
        json!({"model":"Opus","pinned":true}),
        json!({"role_defaults":{"worker":{"model":"opus"}}}),
        json!({"profile":"balanced","preferred":["opus"]}),
        json!({"profile":"balanced","preferred":["fixture-missing"],"fallbacks":["opus"]}),
    ];
    for policy in &policies {
        for scope in [json!({"scope":"provider","provider":"claude"}), json!({"scope":"global"})] {
            let (st, _, p, _, b) = fixture();
            let mut stored = scope.clone();
            if scope["scope"] == "global" {
                stored["scope"] = json!("project");
                stored["project_id"] = json!(p);
                stored["provider"] = json!("claude");
            }
            stored["policy"] = policy.clone();
            // Not confirmed: neither the preview nor the launch invents the route.
            catalog_row(&st, &b, OPUS, json!({}));
            let saved = save(&st.store, &stored);
            if saved.is_err() {
                // A policy that cannot be saved unconfirmed is saved after confirmation below.
                fake_proof(&st, &b, OPUS);
                save(&st.store, &stored).unwrap();
            } else {
                let (preview, launched) = preview_and_launch(&st, &p, &b, None);
                // A pin is blocked. A preference falls back to a confirmed model, the same one in both.
                assert_ne!(preview["model"], OPUS, "{policy}: {preview}");
                match launched {
                    Ok(model) => assert_eq!(model.as_deref(), preview["model"].as_str(), "{policy}"),
                    Err(_) => assert_eq!(preview["status"], "blocked", "{policy}: {preview}"),
                }
                assert_eq!(policy["pinned"] == true, preview["status"] == "blocked", "{policy}: {preview}");
                fake_proof(&st, &b, OPUS);
            }
            let (preview, launched) = preview_and_launch(&st, &p, &b, None);
            assert_eq!((preview["status"].as_str(), preview["model"].as_str()), (Some("selected"), Some(OPUS)), "{policy}: {preview}");
            assert_eq!(launched.unwrap().as_deref(), Some(OPUS), "{policy}");
            // The stored policy keeps what was typed.
            let mut key = stored.clone();
            key.as_object_mut().unwrap().remove("policy");
            assert_eq!(get(&st.store, &key).unwrap()["policy"], *policy);
            // A generic request on top of it agrees with it instead of conflicting.
            let (preview, launched) = preview_and_launch(&st, &p, &b, Some("opus"));
            assert_eq!(preview["model"], OPUS, "{policy}: {preview}");
            assert_eq!(launched.unwrap().as_deref(), Some(OPUS), "{policy}");
        }
    }
}

#[test]
fn denials_and_older_pins_hold_in_preview_and_launch() {
    let confirmed = || {
        let (st, _, p, _, b) = fixture();
        for id in [OPUS, "claude-opus-5-5"] {
            catalog_row(&st, &b, id, json!({}));
            fake_proof(&st, &b, id);
        }
        (st, p, b)
    };
    // Denying the generic name or the exact ID denies both spellings of the request.
    for denied in ["opus", OPUS] {
        let (st, p, b) = confirmed();
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"denied":[denied]}})).unwrap();
        for model in ["opus", OPUS] {
            let (preview, launched) = preview_and_launch(&st, &p, &b, Some(model));
            assert_eq!(preview["status"], "blocked", "{denied} {model}: {preview}");
            assert!(launched.is_err(), "{denied} {model}");
        }
        let (preview, launched) = preview_and_launch(&st, &p, &b, Some("claude-opus-5-5"));
        assert_eq!(preview["model"], "claude-opus-5-5", "{preview}");
        assert_eq!(launched.unwrap().as_deref(), Some("claude-opus-5-5"));
        // The settings default is denied on the legacy path too.
        with_claude_model(&st, "opus");
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{}})).unwrap();
        let s = st.settings();
        let layer = json!({"scope":"provider","provider":"claude","policy":{"denied":[denied]}});
        assert_eq!(resolve(&st.store, &s, BackendKind::Claude, None, None, None, Some(&layer)).unwrap_err().to_string(), "Model denied");
    }
    // An allow-list naming the generic Opus admits the exact ID and nothing else.
    let (st, p, b) = confirmed();
    save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"allowed":["opus"]}})).unwrap();
    let (preview, launched) = preview_and_launch(&st, &p, &b, Some("opus"));
    assert_eq!(preview["model"], OPUS, "{preview}");
    assert_eq!(launched.unwrap().as_deref(), Some(OPUS));
    let (preview, launched) = preview_and_launch(&st, &p, &b, Some("claude-opus-5-5"));
    assert_eq!(preview["status"], "blocked", "{preview}");
    assert!(launched.is_err());

    // An older exact pin stays the route, and a generic request against it is refused, not rewritten.
    let (st, p, b) = confirmed();
    save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"model":"claude-opus-5-5","pinned":true}})).unwrap();
    let (preview, launched) = preview_and_launch(&st, &p, &b, None);
    assert_eq!(preview["model"], "claude-opus-5-5", "{preview}");
    assert_eq!(launched.unwrap().as_deref(), Some("claude-opus-5-5"));
    let (preview, launched) = preview_and_launch(&st, &p, &b, Some("opus"));
    assert_eq!(preview["status"], "blocked", "{preview}");
    assert!(launched.is_err());
    // A Codex policy is never read as Claude's Opus.
    let mut codex = json!({"provider":"codex","model":"opus","denied":["opus"]});
    standard_policy(Some("codex"), &mut codex);
    standard_policy(None, &mut codex);
    assert_eq!(codex, json!({"provider":"codex","model":"opus","denied":["opus"]}));
}

/// T497: a variant whose base is restricted is left out of the ranking, so automatic routing
/// moves on to the next eligible model. Asking for that variant by name is still refused.
#[test]
fn automatic_routing_skips_a_restricted_variant_and_keeps_its_fallback() {
    let wide = format!("{OPUS}[1m]");
    let restrictions: [(&str, Value, Value); 4] = [
        ("generic denial", json!({"denied":["opus"]}), json!({})),
        ("exact denial", json!({"denied":[OPUS]}), json!({})),
        ("paid base", json!({}), json!({"paid":true})),
        ("unavailable base", json!({}), json!({"account_available":false})),
    ];
    for (name, policy, base) in &restrictions {
        let (st, _, p, _, b) = fixture();
        let sonnet = "claude-sonnet-5-5";
        for id in [wide.as_str(), sonnet] {
            catalog_row(&st, &b, id, json!({}));
            fake_proof(&st, &b, id);
        }
        catalog_row(&st, &b, OPUS, base.clone());
        fake_proof(&st, &b, OPUS);
        st.store.conn().execute("DELETE FROM orchestration_models WHERE model='fixture-claude'", []).unwrap();
        let mut routed = policy.clone();
        routed["profile"] = json!("balanced");
        routed["preferred"] = json!([wide, sonnet]);
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":routed})).unwrap();

        let (preview, launched) = preview_and_launch(&st, &p, &b, None);
        assert_eq!((preview["status"].as_str(), preview["model"].as_str()), (Some("selected"), Some(sonnet)), "{name}: {preview}");
        assert_eq!(launched.unwrap().as_deref(), Some(sonnet), "{name}");
        // Named explicitly, the restricted variant and its base are refused in preview and launch.
        for model in [wide.as_str(), "opus[1m]", "opus"] {
            let (preview, launched) = preview_and_launch(&st, &p, &b, Some(model));
            assert_eq!(preview["status"], "blocked", "{name} {model}: {preview}");
            assert!(launched.is_err(), "{name} {model}");
        }
        let e = projects::prepare_thread(&st, &request(&p, &b, Some(&wide)), json!({})).unwrap_err().to_string();
        assert!(e.contains("Routing blocked"), "{name}: {e}");
        // With the restriction lifted the variant is ranked again.
        catalog_row(&st, &b, OPUS, json!({}));
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":{"profile":"balanced","preferred":[wide, sonnet]}})).unwrap();
        let (preview, launched) = preview_and_launch(&st, &p, &b, None);
        assert_eq!(preview["model"], wide.as_str(), "{name}: {preview}");
        assert_eq!(launched.unwrap().as_deref(), Some(wide.as_str()), "{name}");
    }
}

/// T497: the recorded reason follows the same rule as the check. An accepted `[1m]` report is
/// not called a different ID, and a real mismatch still is.
#[test]
fn an_accepted_context_suffix_is_not_reported_as_a_different_id() {
    let (st, _, _, _, b) = fixture();
    let wide = format!("{OPUS}[1m]");
    let reason = |requested: &str, reported: &str| {
        let g = events::begin(&st.store, "seat", None, &b, None, Some(requested), None).unwrap();
        let outcome = events::observe(&st.store, "seat", g, &json!({"type":"system","subtype":"init","model":reported}));
        let body: String = st.store.conn().query_row("SELECT body FROM orchestration_runs WHERE id='seat'", [], |r| r.get(0)).unwrap();
        let run: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((run["requested_model"].as_str(), run["confirmed_model"].as_str()), (Some(requested), Some(reported)));
        (outcome.is_ok(), run["reason"].as_str().unwrap_or_default().to_string())
    };
    const DIFFERENT: &str = "Provider returned a different ID";
    for (requested, reported) in [(wide.as_str(), OPUS), (OPUS, wide.as_str()), (OPUS, OPUS), (wide.as_str(), wide.as_str())] {
        let (ok, text) = reason(requested, reported);
        assert!(ok && text != DIFFERENT, "{requested} -> {reported}: {text}");
    }
    for (requested, reported) in [(OPUS, "claude-opus-5-5"), (wide.as_str(), "claude-opus-5-5[1m]"), (wide.as_str(), "claude-opus-5-5"),
        (OPUS, "claude-sonnet-5-5"), ("claude-opus-5-5", OPUS)] {
        let (ok, text) = reason(requested, reported);
        assert!(!ok && text == DIFFERENT, "{requested} -> {reported}: {text}");
    }
    // A stored alias is accepted within its family and still shows that the ID differs from the name.
    let (ok, text) = reason("opus", "claude-opus-5-5");
    assert!(ok && text == DIFFERENT, "{text}");
}

/// T497: Save accepts a generic opus once the exact ID is confirmed and returns it as typed.
#[test]
fn a_generic_opus_policy_saves_and_previews_through_the_desktop_commands() {
    let (st, _, p, _, b) = fixture();
    catalog_row(&st, &b, OPUS, json!({}));
    fake_proof(&st, &b, OPUS);
    let scope = json!({"scope":"provider","provider":"claude"});
    for policy in [json!({"model":"opus","pinned":true}), json!({"model":"opus"}), json!({"role_defaults":{"worker":{"model":"opus"}}})] {
        let mut draft = scope.clone();
        draft["policy"] = policy.clone();
        draft["account_id"] = json!(b.id);
        // The editor's Preview of the unsaved draft, its Save, and the Preview of what was saved.
        let mut asked = draft.clone();
        asked["scope"] = json!("project");
        asked["project_id"] = json!(p);
        asked["preview_kind"] = json!("policy");
        let before = ipc::preview_state(&st, asked.clone()).unwrap();
        assert_eq!((before["status"].as_str(), before["model"].as_str()), (Some("selected"), Some(OPUS)), "{policy}: {before}");
        let saved = ipc::set_state(&st, draft.clone()).unwrap();
        assert_eq!(saved["policy"], policy, "returned as typed, so the editor's comparison holds");
        asked.as_object_mut().unwrap().remove("policy");
        let after = ipc::preview_state(&st, asked).unwrap();
        assert_eq!(after["model"], OPUS, "{policy}: {after}");
        if policy["pinned"] == true {
            assert_eq!(ipc::get_state(&st, draft).unwrap()["constraints"]["model"], OPUS);
        }
        let (_, launched) = preview_and_launch(&st, &p, &b, None);
        assert_eq!(launched.unwrap().as_deref(), Some(OPUS), "{policy}");
    }
}

/// T507: the model the provider reports is held to the account's policy before it is accepted
/// as the same model as the request. The launch only checked the requested ID.
#[test]
fn a_reported_variant_is_held_to_the_account_policy_before_it_is_accepted() {
    let wide = format!("{OPUS}[1m]");
    const DIFFERENT: &str = "Provider returned a different ID";
    // One real worker thread per case, so project and agent policy layers apply as at launch.
    let report = |st: &Arc<AppState>, p: &str, b: &Account, requested: &str, reported: &str| {
        let t = st.store.create_thread(p, "job", "task", "claude", &b.id, Some(requested), "read_only", "user").unwrap();
        let g = events::begin(&st.store, &t.id, Some(p), b, Some(t.generation), Some(requested), None).unwrap();
        let outcome = events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":reported}));
        let body: String = st.store.conn().query_row("SELECT body FROM orchestration_runs WHERE id=?", [&t.id], |r| r.get(0)).unwrap();
        let run: Value = serde_json::from_str(&body).unwrap();
        // What was requested and what was reported are recorded either way.
        assert_eq!((run["requested_model"].as_str(), run["confirmed_model"].as_str()), (Some(requested), Some(reported)));
        (outcome.map_err(|e| e.to_string()), run["reason"].as_str().unwrap_or_default().to_string(), t.id)
    };
    let deny = |st: &Arc<AppState>, scope: Value, ids: &[&str]| {
        let mut input = scope;
        input["policy"] = json!({"denied": ids});
        save(&st.store, &input).unwrap();
    };

    // Unrestricted: the base request answered with its [1m] variant is accepted, and the reverse.
    let (st, _, p, _, b) = fixture();
    for (requested, reported) in [(OPUS, wide.as_str()), (wide.as_str(), OPUS), (OPUS, OPUS)] {
        let (outcome, reason, _) = report(&st, &p, &b, requested, reported);
        assert!(outcome.is_ok() && reason != DIFFERENT, "{requested} -> {reported}: {outcome:?} {reason}");
    }
    // Open rows for both IDs, even confirmed ones, change nothing.
    for id in [OPUS, wide.as_str()] {
        catalog_row(&st, &b, id, json!({}));
        fake_proof(&st, &b, id);
    }
    assert!(report(&st, &p, &b, OPUS, &wide).0.is_ok());
    // Another Opus is a mismatch, not an equivalent, with or without the suffix.
    for reported in ["claude-opus-5-5", "claude-opus-5-5[1m]", "claude-sonnet-5-5"] {
        let (outcome, reason, _) = report(&st, &p, &b, OPUS, reported);
        assert_eq!(outcome.unwrap_err(), "claude reported a different model than requested", "{reported}");
        assert_eq!(reason, DIFFERENT);
    }

    // Denials of the variant, at each scope a direct selection would meet them.
    for ids in [&[wide.as_str()][..], &["opus[1m]"][..]] {
        for scope in ["global", "provider", "project", "agent"] {
            let (st, _, p, _, b) = fixture();
            let (_, _, agent) = report(&st, &p, &b, OPUS, OPUS);
            let key = match scope {
                "global" => json!({"scope":"global"}),
                "provider" => json!({"scope":"provider","provider":"claude"}),
                "project" => json!({"scope":"project","project_id":p,"provider":"claude"}),
                _ => json!({"scope":"agent","thread_id":agent,"provider":"claude"}),
            };
            // The direct selection is refused...
            deny(&st, key.clone(), ids);
            let direct = if scope == "agent" {
                launch(&st.store, &st.settings(), &b, Some(&p), Some(&agent), Some(&wide), None).map(|_| ())
            } else {
                projects::prepare_thread(&st, &request(&p, &b, Some(&wide)), json!({})).map(|_| ())
            };
            assert!(direct.is_err(), "{scope} {ids:?}");
            // ...and so is receiving it in answer to the base request, on that agent.
            let generation = st.store.thread(&agent).unwrap().generation;
            let g = events::begin(&st.store, &agent, Some(&p), &b, Some(generation), Some(OPUS), None).unwrap();
            let e = events::observe(&st.store, &agent, g, &json!({"type":"system","subtype":"init","model":wide})).unwrap_err().to_string();
            assert!(e.contains(&wide) && e.contains("Model denied"), "{scope} {ids:?}: {e}");
            if scope != "agent" {
                let (outcome, reason, _) = report(&st, &p, &b, OPUS, &wide);
                assert!(outcome.unwrap_err().contains("Model denied"), "{scope} {ids:?}");
                assert_eq!(reason, DIFFERENT);
            }
            // The base itself, exactly as requested, is still accepted.
            let (outcome, reason, _) = report(&st, &p, &b, OPUS, OPUS);
            assert!(outcome.is_ok() && reason != DIFFERENT, "{scope} {ids:?}");
        }
    }
    // A denial in another project, or for Codex, is not this agent's.
    let (st, _, p, _, b) = fixture();
    deny(&st, json!({"scope":"project","project_id":"elsewhere","provider":"claude"}), &[&wide]);
    deny(&st, json!({"scope":"provider","provider":"codex"}), &[&wide]);
    assert!(report(&st, &p, &b, OPUS, &wide).0.is_ok());

    // Usage flags on the reported variant's own row, however it was reached.
    for flag in [json!({"requires_extra_usage":true}), json!({"extra_usage":true}), json!({"paid":true}), json!({"requires_credits":true}),
        json!({"subscription_included":false}), json!({"account_available":false}), json!({"billing":"credits"})] {
        let (st, _, p, _, b) = fixture();
        catalog_row(&st, &b, &wide, flag.clone());
        assert!(projects::prepare_thread(&st, &request(&p, &b, Some(&wide)), json!({})).is_err(), "{flag}");
        for requested in [OPUS, "opus", "opus[1m]"] {
            let (outcome, reason, _) = report(&st, &p, &b, requested, &wide);
            let e = outcome.unwrap_err();
            assert!(e.contains("Model unavailable on this account"), "{flag} {requested}: {e}");
            assert_eq!(reason, DIFFERENT, "{flag} {requested}");
        }
        // The flag stays on the row: the report does not overwrite the evidence.
        let kept: String = st.store.conn()
            .query_row("SELECT body FROM orchestration_models WHERE account=? AND model=?", params![b.id, wide], |r| r.get(0)).unwrap();
        let kept: Value = serde_json::from_str(&kept).unwrap();
        assert!(flag.as_object().unwrap().iter().all(|(k, v)| &kept[k] == v), "{flag}: {kept}");
        assert!(report(&st, &p, &b, OPUS, OPUS).0.is_ok(), "{flag}");
        // Another account's flag is not this account's.
        let other = st.store.add_account(BackendKind::Claude, "other", Some(Path::new("/run/media/system/NVME2TB/WAR/council-test/o"))).unwrap();
        assert!(report(&st, &p, &other, OPUS, &wide).0.is_ok(), "{flag}");
    }
    // A restricted base refuses the variant request answered with the base, and a stored alias
    // answered with a denied or flagged ID.
    let (st, _, p, _, b) = fixture();
    catalog_row(&st, &b, OPUS, json!({"requires_extra_usage":true}));
    assert!(report(&st, &p, &b, &wide, OPUS).0.unwrap_err().contains("Model unavailable on this account"));
    assert!(report(&st, &p, &b, "opus", OPUS).0.unwrap_err().contains("Model unavailable on this account"));
    assert!(report(&st, &p, &b, "opus", &wide).0.is_err(), "the variant answers to its base");
    assert!(report(&st, &p, &b, "opus", "claude-opus-5-5").0.is_ok(), "an older Opus is untouched by 5.6's flag");
    let (st, _, p, _, b) = fixture();
    deny(&st, json!({"scope":"provider","provider":"claude"}), &["opus"]);
    assert!(report(&st, &p, &b, "opus", OPUS).0.unwrap_err().contains("Model denied"));
    assert!(report(&st, &p, &b, "opus[1m]", &wide).0.unwrap_err().contains("Model denied"));
    assert!(report(&st, &p, &b, "opus", "claude-opus-5-5").0.is_ok());
}

/// Review of 55f3b4e: an allow-list that applies to the agent holds the reported ID too, in both
/// directions of the `[1m]` substitution, exactly as it holds a direct selection.
#[test]
fn a_reported_variant_must_be_on_every_applicable_allow_list() {
    let wide = format!("{OPUS}[1m]");
    let confirmed = || {
        let (st, _, p, _, b) = fixture();
        for id in [OPUS, wide.as_str(), "claude-opus-5-5"] {
            catalog_row(&st, &b, id, json!({}));
            fake_proof(&st, &b, id);
        }
        (st, p, b)
    };
    let allow = |st: &Arc<AppState>, scope: Value, ids: &[&str]| {
        let mut input = scope;
        input["policy"] = json!({"allowed": ids});
        save(&st.store, &input).unwrap();
    };
    // A thread routed and begun the way a launch does it, then the provider's report.
    let report = |st: &Arc<AppState>, p: &str, b: &Account, requested: &str, reported: &str| -> Result<String> {
        let t = projects::prepare_thread(st, &request(p, b, Some(requested)), json!({}))?;
        let choice = launch(&st.store, &st.settings(), b, Some(p), Some(&t.id), t.model.as_deref(), None)?;
        let g = events::begin(&st.store, &t.id, Some(p), b, Some(t.generation), choice.model.as_deref(), None)?;
        events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":reported}))?;
        let body: String = st.store.conn().query_row("SELECT body FROM orchestration_runs WHERE id=?", [&t.id], |r| r.get(0))?;
        Ok(serde_json::from_str::<Value>(&body)?["reason"].as_str().unwrap_or_default().to_string())
    };
    let scopes = |p: &str| [
        json!({"scope":"global"}),
        json!({"scope":"provider","provider":"claude"}),
        json!({"scope":"project","project_id":p,"provider":"claude"}),
    ];

    // Both directions: only the base allowed, then only the variant allowed.
    for (allowed, requested, reported) in [(OPUS, OPUS, wide.as_str()), ("opus", "opus", wide.as_str()),
        (wide.as_str(), wide.as_str(), OPUS), ("opus[1m]", "opus[1m]", OPUS)] {
        let (_, p, _) = confirmed();
        for scope in scopes(&p) {
            let (st, p, b) = confirmed();
            let mut scope = scope;
            if scope["project_id"].is_string() {
                scope["project_id"] = json!(p);
            }
            allow(&st, scope.clone(), &[allowed]);
            // Direct selection of the other ID is refused...
            assert!(projects::prepare_thread(&st, &request(&p, &b, Some(reported)), json!({})).is_err(), "{scope} {allowed}");
            // ...and so is receiving it in answer to the allowed request.
            let e = report(&st, &p, &b, requested, reported).unwrap_err().to_string();
            assert!(e.contains(reported) && e.contains("Model not allowed"), "{scope} {allowed}: {e}");
            // The allowed ID reported as requested is accepted and not called a different ID.
            let exact = standard_model(requested).unwrap_or_else(|| requested.to_string());
            assert_ne!(report(&st, &p, &b, requested, &exact).unwrap(), "Provider returned a different ID", "{scope} {allowed}");
            // With both IDs allowed the substitution is accepted again.
            allow(&st, scope.clone(), &[OPUS, &wide]);
            assert_ne!(report(&st, &p, &b, requested, reported).unwrap(), "Provider returned a different ID", "{scope} {allowed}");
            // Two lists apply together: a narrower one at another scope still refuses it.
            allow(&st, json!({"scope":"agent","thread_id":"unrelated","provider":"claude"}), &[allowed]);
            assert!(report(&st, &p, &b, requested, reported).is_ok(), "another agent's list does not apply");
            if scope["scope"] != "global" {
                allow(&st, json!({"scope":"global"}), &[allowed, "fixture-codex"]);
                let e = report(&st, &p, &b, requested, reported).unwrap_err().to_string();
                assert!(e.contains("Model not allowed"), "{scope} {allowed}: {e}");
            }
        }
    }
    // An agent's own allow-list, set after it was routed.
    let (st, p, b) = confirmed();
    let t = projects::prepare_thread(&st, &request(&p, &b, Some(OPUS)), json!({})).unwrap();
    allow(&st, json!({"scope":"agent","thread_id":t.id,"provider":"claude"}), &[OPUS]);
    let g = events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), Some(OPUS), None).unwrap();
    let e = events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":wide})).unwrap_err().to_string();
    assert!(e.contains("Model not allowed"), "{e}");
    // Another project's or Codex's list is not this agent's, and no list allows as before.
    let (st, p, b) = confirmed();
    allow(&st, json!({"scope":"project","project_id":"elsewhere","provider":"claude"}), &[OPUS]);
    allow(&st, json!({"scope":"provider","provider":"codex"}), &["fixture-codex"]);
    assert!(report(&st, &p, &b, OPUS, &wide).is_ok());
    // A list of an older pin: 5.6 reported for it is a mismatch, and a stored alias resolving
    // outside the list is refused.
    let (st, p, b) = confirmed();
    allow(&st, json!({"scope":"provider","provider":"claude"}), &["claude-opus-5-5"]);
    assert!(report(&st, &p, &b, "claude-opus-5-5", "claude-opus-5-5").is_ok());
    assert!(report(&st, &p, &b, "claude-opus-5-5", OPUS).unwrap_err().to_string().contains("different model"));
    let old = st.store.create_thread(&p, "old", "task", "claude", &b.id, Some("opus"), "read_only", "user").unwrap();
    let g = events::begin(&st.store, &old.id, Some(&p), &b, Some(old.generation), Some("opus"), None).unwrap();
    let init = |m: &str| json!({"type":"system","subtype":"init","model":m});
    assert!(events::observe(&st.store, &old.id, g, &init(OPUS)).unwrap_err().to_string().contains("Model not allowed"));
    events::observe(&st.store, &old.id, g, &init("claude-opus-5-5")).unwrap();
}

/// T515: an allow-list admits a reported ID exactly when it admits a direct selection of that
/// ID: exact matching, after a generic `opus` entry has been read as the exact ID.
#[test]
fn allow_list_membership_is_the_same_for_a_direct_selection_and_a_report() {
    let wide = format!("{OPUS}[1m]");
    // (entry, admits the base, admits the variant)
    let entries: [(&str, bool, bool); 12] = [
        ("claude-opus-5-6", true, false),
        ("claude-opus-5-6[1m]", false, true),
        ("opus", true, false),
        ("OPUS", true, false),
        ("Opus", true, false),
        ("opus[1m]", false, true),
        ("Opus[1M]", false, true),
        ("OPUS[1M]", false, true),
        // A mixed-case exact ID is not that ID, for a selection or for a report.
        ("CLAUDE-OPUS-5-6[1M]", false, false),
        ("claude-opus-5-6[1M]", false, false),
        ("CLAUDE-OPUS-5-6", false, false),
        ("Claude-Opus-5-6", false, false),
    ];
    for (entry, base, variant) in entries {
        // Both substitution directions: the request is allowed by its canonical ID, and the
        // entry under test is the only thing that could admit the other ID.
        for (requested, reported, admitted) in [(OPUS, wide.as_str(), variant), (wide.as_str(), OPUS, base)] {
            for scope in ["global", "provider", "project"] {
                let (st, _, p, _, b) = fixture();
                for id in [OPUS, wide.as_str()] {
                    catalog_row(&st, &b, id, json!({}));
                    fake_proof(&st, &b, id);
                }
                let mut key = match scope {
                    "global" => json!({"scope":"global"}),
                    "provider" => json!({"scope":"provider","provider":"claude"}),
                    _ => json!({"scope":"project","project_id":p,"provider":"claude"}),
                };
                key["policy"] = json!({"allowed":[requested, entry]});
                save(&st.store, &key).unwrap();
                let case = format!("{scope} [{requested}, {entry}] -> {reported}");

                let direct = projects::prepare_thread(&st, &request(&p, &b, Some(reported)), json!({}))
                    .and_then(|t| launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None));
                let t = projects::prepare_thread(&st, &request(&p, &b, Some(requested)), json!({})).unwrap();
                let choice = launch(&st.store, &st.settings(), &b, Some(&p), Some(&t.id), t.model.as_deref(), None).unwrap();
                assert_eq!(choice.model.as_deref(), Some(requested), "{case}");
                let g = events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), choice.model.as_deref(), None).unwrap();
                let reported_outcome = events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":reported}));

                assert_eq!(direct.is_ok(), admitted, "direct selection, {case}: {:?}", direct.as_ref().err());
                assert_eq!(reported_outcome.is_ok(), admitted, "report, {case}: {:?}", reported_outcome.as_ref().err());
                if let Err(e) = &reported_outcome {
                    assert!(e.to_string().contains("Model not allowed"), "{case}: {e}");
                }
                // The request reported exactly as requested is always accepted under its own entry.
                let t = projects::prepare_thread(&st, &request(&p, &b, Some(requested)), json!({})).unwrap();
                let g = events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), Some(requested), None).unwrap();
                events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":requested})).unwrap();
            }
        }
    }

    // The other protections on a report are untouched by exact allow-list matching.
    let (st, _, p, _, b) = fixture();
    for id in [OPUS, wide.as_str()] {
        catalog_row(&st, &b, id, json!({}));
        fake_proof(&st, &b, id);
    }
    let report = |policy: Value, row: Value| {
        save(&st.store, &json!({"scope":"provider","provider":"claude","policy":policy})).unwrap();
        let t = st.store.create_thread(&p, "job", "task", "claude", &b.id, Some(OPUS), "read_only", "user").unwrap();
        catalog_row(&st, &b, &wide, row);
        let g = events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), Some(OPUS), None).unwrap();
        events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":wide})).map_err(|e| e.to_string())
    };
    report(json!({"allowed":[OPUS, wide]}), json!({})).unwrap();
    assert!(report(json!({"allowed":[OPUS, wide],"denied":[wide]}), json!({})).unwrap_err().contains("Model denied"));
    assert!(report(json!({"allowed":[OPUS, wide],"denied":["CLAUDE-OPUS-5-6[1M]"]}), json!({})).unwrap_err().contains("Model denied"));
    for flag in [json!({"paid":true}), json!({"requires_extra_usage":true}), json!({"account_available":false})] {
        assert!(report(json!({"allowed":[OPUS, wide]}), flag).unwrap_err().contains("Model unavailable on this account"));
    }
    report(json!({"allowed":[OPUS, wide]}), json!({})).unwrap();
}

/// One matrix over every way a model is chosen: whatever the spelling and the policy, the
/// preview, the launch, the settings default and a report of that ID give the same answer, and
/// the recorded run names the same ID.
#[test]
fn every_path_gives_the_same_answer_for_the_same_model() {
    let wide = format!("{OPUS}[1m]");
    let old = "claude-opus-5-5";
    // (policy, flag on the base row, admits the base, admits the variant, admits the older pin)
    let cases: Vec<(Value, Value, bool, bool, bool)> = vec![
        (json!({}), json!({}), true, true, true),
        (json!({"denied":["opus"]}), json!({}), false, false, true),
        (json!({"denied":[OPUS]}), json!({}), false, false, true),
        (json!({"denied":["CLAUDE-OPUS-5-6"]}), json!({}), false, false, true),
        (json!({"denied":["Opus[1M]"]}), json!({}), true, false, true),
        (json!({"denied":["Claude-Opus-5-6[1M]"]}), json!({}), true, false, true),
        (json!({"denied":[old]}), json!({}), true, true, false),
        (json!({"denied":["Claude-Opus-5-5"]}), json!({}), true, true, false),
        (json!({"allowed":["opus"]}), json!({}), true, false, false),
        (json!({"allowed":[OPUS, wide]}), json!({}), true, true, false),
        (json!({"allowed":["CLAUDE-OPUS-5-6"]}), json!({}), false, false, false),
        (json!({"allowed":[OPUS, wide],"denied":["OPUS[1m]"]}), json!({}), true, false, false),
        (json!({}), json!({"paid":true}), false, false, true),
        (json!({}), json!({"requires_extra_usage":true}), false, false, true),
        (json!({}), json!({"account_available":false}), false, false, true),
    ];
    for scope in ["global", "provider", "project"] {
        for (policy, flag, base, variant, older) in &cases {
            let (st, _, p, _, b) = fixture();
            for id in [OPUS, wide.as_str(), old] {
                catalog_row(&st, &b, id, if id == OPUS { flag.clone() } else { json!({}) });
                fake_proof(&st, &b, id);
            }
            let mut key = match scope {
                "global" => json!({"scope":"global"}),
                "provider" => json!({"scope":"provider","provider":"claude"}),
                _ => json!({"scope":"project","project_id":p,"provider":"claude"}),
            };
            key["policy"] = policy.clone();
            // Written directly: some cases name IDs an editor would not offer.
            st.store.conn()
                .execute("INSERT OR REPLACE INTO orchestration_policy VALUES(?,?)", params![super::super::key(&key).unwrap(), policy.to_string()])
                .unwrap();
            for (spelling, id, admitted) in [("opus", OPUS, *base), ("OPUS", OPUS, *base), (OPUS, OPUS, *base),
                ("opus[1m]", wide.as_str(), *variant), ("Opus[1M]", wide.as_str(), *variant), (wide.as_str(), wide.as_str(), *variant),
                (old, old, *older)] {
                let case = format!("{scope} {policy} {flag} {spelling}");
                let (preview, launched) = preview_and_launch(&st, &p, &b, Some(spelling));
                assert_eq!(preview["status"] == "selected", admitted, "preview, {case}: {preview}");
                assert_eq!(launched.is_ok(), admitted, "launch, {case}: {:?}", launched.as_ref().err());
                with_claude_model(&st, spelling);
                let default = launch(&st.store, &st.settings(), &b, Some(&p), None, None, None);
                with_claude_model(&st, "");
                if admitted {
                    assert_eq!(preview["model"], id, "{case}");
                    assert_eq!(launched.unwrap().as_deref(), Some(id), "{case}");
                }
                // The settings default is a preference: routing may choose another eligible model
                // for it, but it never launches one that is refused by name.
                if let Ok(choice) = &default {
                    assert!(admitted || choice.model.as_deref() != Some(id), "settings, {case}: {:?}", choice.model);
                }
            }
            // Claude reports the other form of the same ID than was requested.
            for (asked, reported, admitted) in [(OPUS, wide.as_str(), *variant), (wide.as_str(), OPUS, *base)] {
                let case = format!("{scope} {policy} {flag} {asked} -> {reported}");
                let t = st.store.create_thread(&p, "job", "task", "claude", &b.id, Some(asked), "read_only", "user").unwrap();
                let g = events::begin(&st.store, &t.id, Some(&p), &b, Some(t.generation), Some(asked), None).unwrap();
                let seen = events::observe(&st.store, &t.id, g, &json!({"type":"system","subtype":"init","model":reported}));
                assert_eq!(seen.is_ok(), admitted, "report, {case}: {:?}", seen.err());
                let body: String = st.store.conn().query_row("SELECT body FROM orchestration_runs WHERE id=?", [&t.id], |r| r.get(0)).unwrap();
                let body: Value = serde_json::from_str(&body).unwrap();
                assert_eq!((body["requested_model"].as_str(), body["confirmed_model"].as_str()), (Some(asked), Some(reported)), "{case}");
                assert_eq!(body["reason"] == "Provider returned a different ID", !admitted, "{case}: {body}");
            }
        }
    }
    // A suffix typed in another letter case is the same request.
    let (st, _, _, _, b) = fixture();
    let g = events::begin(&st.store, "seat", None, &b, None, Some("claude-opus-5-5[1M]"), None).unwrap();
    events::observe(&st.store, "seat", g, &json!({"type":"system","subtype":"init","model":"claude-opus-5-5[1m]"})).unwrap();
}
