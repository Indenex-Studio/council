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
            scope: &scope(),
            writable: true,
            now_ms: 50,
        },
        "Bash",
        &json!({"command":cmd}),
    )
}
#[test]
fn exact_scope_lifetime_and_revocation() {
    let mut g = grant("Bash", Test, "");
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
            scope: &scope(),
            writable: false,
            now_ms: 1
        },
        "Bash",
        &json!({"command":"cargo test"})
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
        let g = grant("Bash", op, "");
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
fn provider_requests() {
    let c = Context {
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
                &json!({"file_path":format!("{}/{path}",c.scope.workspace)})
            ),
            expected
        );
    }
}
#[test]
fn browser_and_server_are_narrow() {
    let c = Context {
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
    let mut argv = "vite --host 127.0.0.1 --port 1420 --strictPort"
        .split_whitespace()
        .map(String::from)
        .collect::<Vec<_>>();
    assert!(evaluate(&gs, &c, Request::IsolatedServer { argv: &argv }));
    argv[2] = "0.0.0.0".into();
    assert!(!evaluate(&gs, &c, Request::IsolatedServer { argv: &argv }));
}

#[test]
fn github_is_bound_to_repo_tool_and_role() {
    let mut read = grant("github_pr_view", Github, "x/y");
    let c = Context {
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
        scope: &publish.scope,
        writable: false,
        now_ms: 1
    }));
}

#[test]
fn deny_unknown_provider_fields_and_privilege_escalation() {
    let c = Context {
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
