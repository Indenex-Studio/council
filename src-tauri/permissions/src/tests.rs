use super::*;
use serde_json::json;

fn scope() -> Scope {
    Scope {
        project: "p".into(),
        device: "this".into(),
        workspace: env!("CARGO_MANIFEST_DIR").into(),
        role: "worker".into(),
    }
}
fn grant(tool: &str, operation: Operation, target: &str) -> Grant {
    Grant {
        scope: scope(),
        tool: tool.into(),
        operation,
        argv: vec![],
        target: target.into(),
        expires_ms: Some(100),
        persistent: false,
        revoked: false,
    }
}
fn allowed(g: &Grant, cmd: &str) -> bool {
    approval(
        std::slice::from_ref(g),
        &Context {
            allowed_sites: &["docs.test".into()],
            scope: &scope(),
            writable: true,
            now_ms: 50,
        },
        "commandExecution",
        &json!({"command":cmd, "cwd":scope().workspace}),
    )
}
#[test]
fn exact_scope_lifetime_and_revocation() {
    let mut g = grant("commandExecution", Test, "");
    assert!(allowed(&g, "cargo test"));
    g.argv = vec!["cargo".into(), "test".into()];
    assert!(!allowed(&g, "cargo test --lib"));
    for field in 0..7 {
        let mut bad = g.clone();
        match field {
            0 => bad.scope.project.push('x'),
            1 => bad.scope.device.push('x'),
            2 => bad.scope.workspace.push('x'),
            3 => bad.scope.role = "coordinator".into(),
            4 => bad.expires_ms = Some(50),
            5 => bad.revoked = true,
            _ => bad.expires_ms = None,
        }
        assert!(!allowed(&bad, "cargo test"));
    }
    g.expires_ms = None;
    g.persistent = true;
    assert!(allowed(
        &serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap(),
        "cargo test"
    ));
    assert!(!approval(
        &[g],
        &Context {
            allowed_sites: &["docs.test".into()],
            scope: &scope(),
            writable: false,
            now_ms: 1
        },
        "commandExecution",
        &json!({"command":"cargo test","cwd":scope().workspace})
    ));
}
#[test]
fn no_shell_or_owner_action_escape() {
    for (op, cmd) in [
        (Test, "cargo test --lib"),
        (Commit, "git commit -m 'checked tests'"),
        (Stage, "git add -- src/lib.rs"),
        (Read, "cat Cargo.toml"),
        (Branch, "git switch -c feature/foo"),
        (Build, "npm run build"),
    ] {
        let g = grant("commandExecution", op, "");
        assert!(allowed(&g, cmd), "{cmd}");
        for bad in [
            "git push",
            "git branch -D main",
            "git add -- ../Cargo.toml",
            "git add -- .",
            "cat /etc/passwd",
            "cat .env",
            "git commit --amend",
            "npm run deploy",
            "cargo test && rm x",
            "cargo test\nid",
            "git commit -m $(id)",
            "curl x",
            "unknown",
            "vite --host 0.0.0.0",
        ] {
            assert!(!allowed(&g, bad), "{bad}")
        }
    }
}
#[test]
fn shell_requires_host_cwd_even_for_exact_argv() {
    let c = Context {
        scope: &scope(),
        allowed_sites: &[],
        writable: true,
        now_ms: 1,
    };
    for (op, command) in [
        (Read, "cat Cargo.toml"),
        (Stage, "git add -- src/lib.rs"),
        (Build, "cargo build"),
        (Test, "cargo test"),
        (Commit, "git commit -m reviewed"),
        (Branch, "git branch topic"),
    ] {
        let mut old = grant("Bash", op, "");
        old.argv = command.split_whitespace().map(String::from).collect();
        let mut codex = old.clone();
        codex.tool = "commandExecution".into();
        let gs = [old, codex];
        let mut input = json!({"command":command});
        for tool in ["Bash", "commandExecution"] {
            assert!(!approval(&gs, &c, tool, &input));
        }
        for cwd in ["", "/outside", &format!("{}/src", c.scope.workspace)] {
            input["cwd"] = json!(cwd);
            assert!(!approval(&gs, &c, "commandExecution", &input));
        }
        input["cwd"] = json!(c.scope.workspace);
        assert!(!approval(&gs, &c, "Bash", &input));
        assert!(approval(&gs, &c, "commandExecution", &input), "{command}");
    }
}

#[test]
fn provider_requests() {
    let c = Context {
        allowed_sites: &["docs.test".into()],
        scope: &scope(),
        writable: true,
        now_ms: 1,
    };
    let gs = [grant("commandExecution", Test, ""), grant("Edit", Edit, "")];
    let mut v = json!({"cwd":c.scope.workspace,"command":"/usr/bin/bash -lc 'cargo test'"});
    assert!(approval(&gs, &c, "commandExecution", &v));
    v["networkApprovalContext"] = json!({});
    assert!(!approval(&gs, &c, "commandExecution", &v));
    assert!(!approval(&gs, &c, "permissions", &v));
    for (path, expected) in [
        ("src/lib.rs", true),
        ("../Cargo.toml", false),
        (".git/config", false),
    ] {
        assert_eq!(
            approval(
                &gs,
                &c,
                "Edit",
                &json!({"old_string":"a","new_string":"b","file_path":format!("{}/{path}",c.scope.workspace)})
            ),
            expected
        );
    }
}
#[test]
fn browser_and_server_are_narrow() {
    let c = Context {
        allowed_sites: &["docs.test".into()],
        scope: &scope(),
        writable: true,
        now_ms: 1,
    };
    let gs = [
        grant("mcp__browser__navigate", Browse, "docs.test"),
        grant("mcp__browser__download", Download, "https://docs.test/a"),
        grant("sandbox_server", Server, ""),
    ];
    let browse = |url: &str| approval(&gs, &c, "mcp__browser__navigate", &json!({"url":url}));
    assert!(browse("https://docs.test/a"));
    for u in [
        "https://docs.test.evil/a",
        "https://docs.test@evil.test/a",
        "http://docs.test",
        "https://docs.test:443/a",
    ] {
        assert!(!browse(u))
    }
    assert!(!approval(
        &gs,
        &c,
        "mcp__browser__download",
        &json!({"url":"https://docs.test/b"})
    ));
    assert!(evaluate(&gs, &c, Request::IsolatedServer));
    assert!(!approval(
        &gs,
        &c,
        "Bash",
        &json!({"command":"vite --host 127.0.0.1 --port 1420 --strictPort"})
    ));
}

#[test]
fn github_is_bound_to_repo_tool_and_role() {
    let mut read = grant("github_pr_view", Github, "x/y");
    let c = Context {
        allowed_sites: &["docs.test".into()],
        scope: &scope(),
        writable: false,
        now_ms: 1,
    };
    let check = |tool, repo| {
        evaluate(
            std::slice::from_ref(&read),
            &c,
            Request::Github { tool, repo },
        )
    };
    assert!(check("github_pr_view", "x/y"));
    assert!(!check("github_pr_checks", "x/y"));
    assert!(!check("github_pr_view", "x/another"));
    assert!(!check("github_issue_update", "x/y"));
    read.revoked = true;
    assert!(!evaluate(
        &[read],
        &c,
        Request::Github {
            tool: "github_pr_view",
            repo: "x/y"
        }
    ));
    let mut publish = grant("open_pr", Publish, "x/y");
    assert!(!publish.valid());
    publish.scope.role = "coordinator".into();
    let publish_ok = |ctx| {
        evaluate(
            std::slice::from_ref(&publish),
            ctx,
            Request::ReviewedPublish { repo: "x/y" },
        )
    };
    assert!(!publish_ok(&c));
    assert!(publish_ok(&Context {
        allowed_sites: &["docs.test".into()],
        scope: &publish.scope,
        writable: false,
        now_ms: 1
    }));
}

#[test]
fn deny_unknown_provider_fields_and_privilege_escalation() {
    let c = Context {
        allowed_sites: &["docs.test".into()],
        scope: &scope(),
        writable: true,
        now_ms: 1,
    };
    let gs = [grant("commandExecution", Test, "")];
    for field in [
        "permissions",
        "networkApprovalContext",
        "additionalPermissions",
        "kind",
        "unknown",
    ] {
        let mut v = json!({"cwd":c.scope.workspace,"command":"cargo test"});
        v[field] = json!("network");
        assert!(!approval(&gs, &c, "commandExecution", &v));
    }
    for tool in [
        "writeStdin",
        "fileChange",
        "mcp__browser__click",
        "purchase",
        "visual_signoff",
        "change_settings",
    ] {
        assert!(!approval(&gs, &c, tool, &json!({"command":"cargo test"})));
    }
}

#[test]
fn download_needs_exact_file_and_current_source() {
    let source = "https://assets.test/export/model.glb";
    let tool = "mcp__browser__download";
    let gs = [grant(tool, Download, source)];
    let check = |url: &str, sites: &[String]| {
        approval(
            &gs,
            &Context {
                scope: &scope(),
                allowed_sites: sites,
                writable: true,
                now_ms: 2,
            },
            tool,
            &json!({"url":url}),
        )
    };
    let allowed = ["assets.test".to_owned()];
    assert!(check(source, &allowed));
    assert!(!check(source, &[]));
    assert!(!check(source, &["*.test".into()]));
    for bad in [
        "https://assets.test/other.glb",
        "https://sub.assets.test/export/model.glb",
        "https://assets.test.evil/export/model.glb",
        "http://assets.test/export/model.glb",
        "https://assets.test@evil.test/export/model.glb",
        "https://assets.test/export/model.glb?next=evil",
        "https://assets.test/a/../export/model.glb",
        "https://assets.test/%2e%2e/model.glb",
        "https://assets.test/export/model.glb#fragment",
        "https://assets.test:443/export/model.glb",
    ] {
        assert!(!check(bad, &allowed), "{bad}");
    }
    let c = Context {
        scope: &scope(),
        allowed_sites: &allowed,
        writable: true,
        now_ms: 2,
    };
    assert!(!approval(
        &gs,
        &c,
        tool,
        &json!({"url":source,"path":"/tmp/x"})
    ));
    for target in [
        "https://assets.test/",
        "https://assets.test/%2fprivate",
        "https://assets.test/go?url=x",
        "https://localhost/x",
        "https://127.0.0.1/x",
    ] {
        assert!(!grant(tool, Download, target).valid());
    }
}

#[test]
fn even_persistent_or_exact_rows_cannot_grant_owner_actions() {
    let mut gs = Vec::new();
    for tool in [
        "Bash",
        "commandExecution",
        "Edit",
        "Write",
        "Read",
        "sandbox_server",
        "mcp__browser__navigate",
        "mcp__browser__download",
    ] {
        for op in [
            Read, Edit, Stage, Commit, Branch, Build, Test, Server, Browse, Download, Publish,
            Github,
        ] {
            let mut g = grant(tool, op, "");
            g.expires_ms = None;
            g.persistent = true;
            gs.push(g);
        }
    }
    let c = Context {
        scope: &scope(),
        allowed_sites: &["shop.test".into()],
        writable: true,
        now_ms: 1,
    };
    for action in [
        "approve_visual",
        "request_visual_signoff",
        "signoff",
        "record_review",
        "open_pr",
        "publish",
        "delete_file",
        "stop_worker",
        "move_runners",
        "deploy_production",
        "purchase",
        "checkout",
        "account_update",
        "change_settings",
        "change_project",
        "permissions",
        "mcp__browser__click",
        "mcp__browser__evaluate",
        "mcp__wallet__pay",
        "mcp__account__login",
        "mcp__computer__use",
    ] {
        assert!(
            !approval(
                &gs,
                &c,
                action,
                &json!({"url":"https://shop.test/pay","command":"cargo test"})
            ),
            "{action}"
        );
    }
    for cmd in [
        "git push origin main",
        "git reset --hard",
        "git clean -fd",
        "git switch -c production",
        "gh pr merge 1",
        "gh issue edit 1 --add-label cleared",
        "npm run deploy",
        "npm publish",
        "rm file",
        "sudo id",
        "gh auth login",
        "kill 1",
        "sh script",
    ] {
        let mut exact = grant("commandExecution", Build, "");
        exact.argv = cmd.split_whitespace().map(String::from).collect();
        assert!(!allowed(&exact, cmd));
        assert!(!approval(
            &gs,
            &c,
            "commandExecution",
            &json!({"command":cmd,"cwd":c.scope.workspace})
        ));
    }
    let file = format!("{}/Cargo.toml", c.scope.workspace);
    assert!(!approval(
        &gs,
        &c,
        "Write",
        &json!({"file_path":file,"content":""})
    ));
    assert!(!approval(
        &gs,
        &c,
        "Edit",
        &json!({"file_path":file,"old_string":"text","new_string":""})
    ));
}

#[test]
fn unsupported_devices_and_read_only_cannot_use_server_or_commands() {
    for device in ["this", "remote", "cloud", "unknown"] {
        let mut s = scope();
        s.device = device.into();
        for writable in [true, false] {
            let c = Context {
                scope: &s,
                allowed_sites: &[],
                writable,
                now_ms: 1,
            };
            let mut gs = [
                grant("sandbox_server", Server, ""),
                grant("commandExecution", Build, ""),
            ];
            for g in &mut gs {
                g.scope = s.clone()
            }
            let ok = writable && device == "this";
            assert_eq!(evaluate(&gs, &c, Request::IsolatedServer), ok);
            assert_eq!(
                approval(
                    &gs,
                    &c,
                    "commandExecution",
                    &json!({"command":"cargo build","cwd":s.workspace})
                ),
                ok
            );
        }
    }
}

#[test]
fn indirect_claims_require_exact_owner_confirmation_on_both_paths() {
    for cloud in [true, false] {
        let claim = Claim::new("p", "org/game", 3, "codex", cloud, "test");
        let padded = Claim::new("p", "org/game", 3, "codex", cloud, "  test\n ");
        assert!(claim.authorized("coordinator", Some(&padded)));
        assert_eq!(Claim::canonical_title("  Fix \t the grip\n"), "Fix the grip");
        assert!(claim.authorized("user", None));
        assert!(!claim.authorized("coordinator", None));
        assert!(claim.authorized("coordinator", Some(&claim)));
        assert!(!claim.authorized("unknown", Some(&claim)));
        for changed in [
            Claim::new("p", "org/game", 4, "codex", cloud, "test"),
            Claim::new("p", "org/game", 3, "codex", !cloud, "test"),
            Claim::new("p", "org/other", 3, "codex", cloud, "test"),
            Claim::new("p", "org/game", 3, "claude", cloud, "test"),
            Claim::new("other", "org/game", 3, "codex", cloud, "test"),
            Claim::new("p", "org/game", 3, "codex", cloud, "different"),
        ] {
            assert!(!changed.authorized("coordinator", Some(&claim)))
        }
    }
}
