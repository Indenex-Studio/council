//! Offline T215 replay. Only synthetic responses enter this transport.
use super::*;
use std::{cell::Cell, collections::HashMap, time::Instant};

const BASE: &str = "7c9a3479147d88c45d78f40d99be3422bbfe44b5";
const HEAD: &str = "6100034d5ae56d49ed46d9d32964db4b0dc84d05";
const COMPARE: &str = "github_compare";
const FILE: &str = "github_file_at_commit";
const BRANCH: &str = "github_branch_head";

// One exclusive slot per review. No in-flight work is shared. Production has
// neither a verified gh principal/repository ID nor a revocable review grant
// here. Only a trusted host could supply these facts afresh, never tool JSON.
const RETAIN_LIMIT: usize = 256 * 1024;
const TTL: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Eq)]
struct Scope {
    project: u64,
    repo: &'static str,
    repo_id: u64,
    account: u64,
    grant_generation: u64,
    review_session: u64,
    lifetime: u64,
    valid_until: Instant,
}

struct Entry {
    scope: Scope,
    route: String,
    expires: Instant,
    bytes: Box<[u8]>,
}

// Keep the synthetic authority paired exclusively with the fake transport.
struct Attempt<'a> {
    source: &'a mut Fake,
    scope: Scope,
    now: Instant,
    entry: Option<Entry>,
}

impl Transport for Attempt<'_> {
    async fn branch(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        self.entry = None;
        self.source.branch(name).await
    }

    async fn pinned(&mut self, route: &str) -> Result<Option<Vec<u8>>> {
        // Only read_from constructs these bounded full-SHA routes. Page and
        // offset select output locally and never affect the upstream request.
        if let Some(hit) = &self.entry {
            if hit.scope == self.scope && hit.route == route && self.now < hit.expires {
                return Ok(Some(hit.bytes.to_vec()));
            }
        }
        self.entry = None;
        let result = self.source.pinned(route).await?;
        if let Some(bytes) = result.as_ref().filter(|b| b.len() <= RETAIN_LIMIT) {
            self.entry = Some(Entry {
                scope: self.scope,
                route: route.into(),
                expires: (self.now + TTL).min(self.scope.valid_until),
                bytes: bytes.as_slice().into(),
            });
        }
        Ok(result)
    }
}

struct Reader<'a> {
    source: Fake,
    host: &'a Host,
    reuse: bool,
    saved: Option<Entry>,
}

impl Reader<'_> {
    async fn read(&mut self, name: &str, args: &Value) -> Result<String> {
        // Take before any fallible work. Denial, cancellation, missing or bad
        // data, and even local page/offset/output errors leave nothing behind.
        let entry = self.saved.take().filter(|_| self.reuse);
        let (scope, now) = self.host.verify()?;
        let mut attempt = Attempt {
            source: &mut self.source,
            scope,
            now,
            entry,
        };
        let output = if self.reuse {
            read_from(&mut attempt, name, args).await?
        } else {
            read_from(attempt.source, name, args).await?
        };
        let (live, end) = self.host.verify()?;
        ensure!(live == scope, "Review authorization changed");
        self.saved = attempt.entry.filter(|e| end < e.expires);
        Ok(output)
    }
}

// Synthetic authority with an explicit monotonic clock. A new authorization
// after revocation must have a new lifetime even if all other IDs are reused.
struct Host {
    current: Cell<Option<Scope>>,
    enabled: Cell<bool>,
    now: Cell<Instant>,
    checks: Cell<usize>,
}

impl Host {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            current: Cell::new(Some(Scope {
                project: 1,
                repo: "Indenex-Studio/council",
                repo_id: 2,
                account: 3,
                grant_generation: 4,
                review_session: 5,
                lifetime: 6,
                valid_until: now + TTL * 2,
            })),
            enabled: Cell::new(true),
            now: Cell::new(now),
            checks: Cell::new(0),
        }
    }

    fn verify(&self) -> Result<(Scope, Instant)> {
        self.checks.set(self.checks.get() + 1);
        ensure!(self.enabled.get(), "GitHub disabled");
        let scope = self.current.get().context("Revoked")?;
        validate_repo(scope.repo)?;
        let now = self.now.get();
        ensure!(now < scope.valid_until, "Expired");
        Ok((scope, now))
    }

    fn reader(&self, reuse: bool) -> Reader<'_> {
        Reader {
            source: Fake::default(),
            host: self,
            reuse,
            saved: None,
        }
    }
}

#[derive(Default)]
struct Fake {
    responses: HashMap<String, Vec<u8>>,
    fail: bool,
    comparisons: usize,
    files: usize,
    branches: usize,
}

impl Transport for Fake {
    async fn branch(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        self.branches += 1;
        Ok(self.responses.get(&format!("branches/{name}")).cloned())
    }

    async fn pinned(&mut self, route: &str) -> Result<Option<Vec<u8>>> {
        if route.starts_with("compare/") {
            self.comparisons += 1;
        } else {
            ensure!(route.starts_with("contents/"), "unexpected route");
            self.files += 1;
        }
        // Allow a concurrent revocation or replacement before completion.
        tokio::task::yield_now().await;
        ensure!(!self.fail, "Transport unavailable");
        Ok(self.responses.get(route).cloned())
    }
}

fn file_body(bytes: &[u8]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "type": "file", "encoding": "base64", "size": bytes.len(),
        "content": base64::engine::general_purpose::STANDARD.encode(bytes),
    }))
    .unwrap()
}

// T215 decisions.md: PR #3's first parent to the merge, not the topic tip.
// Frozen paths and blob sizes keep this reproducible even in shallow checkouts.
// None of the original chunks split a code point at a 12,000-byte boundary.
const BLOBS: [(&str, usize); 11] = [
    ("src-tauri/src/backends/codex.rs", 36_192),
    ("src-tauri/src/github/mod.rs", 28_052),
    ("src-tauri/src/github/review.rs", 8_329),
    ("src-tauri/src/mcp/tools.rs", 61_394),
    ("src-tauri/src/projects/coordinator.rs", 33_611),
    ("src-tauri/src/projects/mod.rs", 128_726),
    ("src-tauri/src/projects/review.rs", 2_702),
    ("src-tauri/src/projects/review_tests.rs", 16_176),
    ("src-tauri/src/store/mod.rs", 10_015),
    ("src-tauri/tests/fakes/fake_gh.sh", 1_856),
    ("src-tauri/tests/integration.rs", 27_162),
];

async fn replay(reuse: bool) -> Result<(Vec<String>, Fake)> {
    let host = Host::new();
    let mut reader = host.reader(reuse);
    let mut files = Vec::new();
    for (index, (path, size)) in BLOBS.into_iter().enumerate() {
        files.push(json!({"filename": path, "status": "modified"}));
        reader.source.responses.insert(
            format!("contents/{path}?ref={HEAD}"),
            file_body(&vec![b'a' + index as u8; size]),
        );
    }
    reader.source.responses.insert(
        format!("compare/{BASE}...{HEAD}?per_page=1&page=1"),
        serde_json::to_vec(&json!({"files": files, "merge_base_commit": {"sha": BASE}}))?,
    );

    let mut pages = Vec::new();
    let mut paths = Vec::new();
    let mut page = Some(1);
    while let Some(n) = page {
        assert!(pages.len() < 3);
        let args = json!({"base": BASE, "head": HEAD, "page": n});
        let output = reader.read(COMPARE, &args).await?;
        let v: Value = serde_json::from_str(&output)?;
        for file in v["files"].as_array().unwrap() {
            paths.push(file["filename"].as_str().unwrap().to_owned());
        }
        page = v["next_page"].as_u64();
        pages.push(output);
    }
    assert_eq!(paths, BLOBS.map(|(path, _)| path));

    let mut covered = 0;
    let mut modeled_decoded_bytes = 0;
    for (path, (_, size)) in paths.iter().zip(BLOBS) {
        let mut offset = Some(0);
        let mut received = 0;
        while let Some(start) = offset {
            assert!(pages.len() < 39);
            assert_eq!(start, received as u64);
            let args = json!({"commit": HEAD, "path": path, "offset": start});
            let output = reader.read(FILE, &args).await?;
            modeled_decoded_bytes += size;
            let v: Value = serde_json::from_str(&output)?;
            received += v["content"].as_str().unwrap().len();
            offset = v["next_offset"].as_u64();
            pages.push(output);
        }
        assert_eq!(received, size);
        covered += received;
    }
    assert_eq!(covered, 354_215);
    assert_eq!(modeled_decoded_bytes, 2_250_847);
    assert_eq!(pages.len(), 39);
    assert_eq!(host.checks.get(), 2 * pages.len());
    Ok((pages, reader.source))
}

#[tokio::test]
async fn t215_identical_pages_with_fewer_fake_requests() -> Result<()> {
    let (baseline, direct) = replay(false).await?;
    let (pages, reused) = replay(true).await?;
    // Counts only. Both paths still parse and decode every page.
    assert!(pages == baseline);
    assert_eq!((direct.comparisons, direct.files), (3, 36));
    assert_eq!((reused.comparisons, reused.files), (1, 11));
    Ok(())
}

#[tokio::test]
async fn branch_lookups_are_live_and_validate_the_response() -> Result<()> {
    let host = Host::new();
    let mut reader = host.reader(true);
    let args = json!({"branch": "main"});
    for sha in [BASE, HEAD] {
        reader
            .source
            .responses
            .insert("branches/main".into(), sha.into());
        let out = reader.read(BRANCH, &args).await?;
        assert!(reader.saved.is_none());
        assert_eq!(serde_json::from_str::<Value>(&out)?["sha"], sha);
    }
    reader
        .source
        .responses
        .insert("branches/main".into(), b"bad".to_vec());
    assert!(reader.read(BRANCH, &args).await.is_err());
    assert!(reader
        .read(BRANCH, &json!({"branch": "../x"}))
        .await
        .is_err());
    assert_eq!(reader.source.branches, 3);
    Ok(())
}

fn file_args() -> Value {
    json!({"commit": HEAD, "path": "a b"})
}

impl Fake {
    fn respond(&mut self, body: Vec<u8>) {
        self.responses
            .insert(format!("contents/a%20b?ref={HEAD}"), body);
    }
}

#[tokio::test]
async fn every_scope_change_forces_a_fresh_fetch() -> Result<()> {
    let host = Host::new();
    let s = host.current.get().unwrap();
    let args = file_args();
    for changed in [
        Scope { project: 7, ..s },
        Scope {
            repo: "other/repo",
            ..s
        },
        Scope { repo_id: 7, ..s },
        Scope { account: 7, ..s },
        Scope {
            grant_generation: 7,
            ..s
        },
        Scope {
            review_session: 7,
            ..s
        },
        Scope { lifetime: 7, ..s },
        Scope {
            valid_until: s.valid_until + TTL,
            ..s
        },
    ] {
        host.current.set(Some(s));
        let mut reader = host.reader(true);
        reader.source.respond(file_body(b"original"));
        reader.read(FILE, &args).await?;
        host.current.set(Some(changed));
        reader.source.respond(file_body(b"replacement"));
        let out = reader.read(FILE, &args).await?;
        assert_eq!(
            serde_json::from_str::<Value>(&out)?["content"],
            "replacement"
        );
        assert_eq!(reader.source.files, 2);
    }
    Ok(())
}

#[tokio::test]
async fn access_and_expiry_are_rechecked_even_on_hits() -> Result<()> {
    let host = Host::new();
    let s = host.current.get().unwrap();
    let mut reader = host.reader(true);
    let args = file_args();
    reader.source.respond(file_body(b"text"));
    let start = host.now.get();
    reader.read(FILE, &args).await?;
    host.now.set(start + TTL / 2);
    reader.read(FILE, &args).await?;
    assert_eq!(reader.source.files, 1);
    host.now.set(start + TTL); // A hit must not extend retention.
    reader.read(FILE, &args).await?;
    assert_eq!(reader.source.files, 2);

    host.enabled.set(false);
    assert!(reader.read(FILE, &args).await.is_err());
    assert!(reader.saved.is_none());
    host.enabled.set(true);
    reader.read(FILE, &args).await?;
    host.current.set(None);
    assert!(reader.read(FILE, &args).await.is_err());
    assert!(reader.saved.is_none());
    let until = host.now.get() + TTL / 2;
    host.current.set(Some(Scope {
        lifetime: 7,
        valid_until: until,
        ..s
    }));
    reader.read(FILE, &args).await?;
    assert_eq!(reader.saved.as_ref().unwrap().expires, until);
    host.now.set(until);
    assert!(reader.read(FILE, &args).await.is_err());
    assert!(reader.saved.is_none());
    assert_eq!(reader.source.files, 4);
    Ok(())
}

#[tokio::test]
async fn failures_do_not_seed_entries_or_hide_retries() -> Result<()> {
    let host = Host::new();
    let mut reader = host.reader(true);
    let args = file_args();
    reader.source.fail = true;
    assert!(reader.read(FILE, &args).await.is_err());
    reader.source.fail = false;
    assert!(reader.read(FILE, &args).await.is_err()); // 404
    for body in [
        b"{".to_vec(),
        br#"{"type":"file","encoding":"base64","content":"!","size":1}"#.to_vec(),
        br#"{"type":"file","encoding":"base64","content":"YQ==","size":2}"#.to_vec(),
        file_body(&[0]),
        file_body(&[0xff]),
        file_body(&vec![1; FILE_CHUNK]), // exceeds the escaped output limit
    ] {
        reader.source.respond(body);
        assert!(reader.read(FILE, &args).await.is_err());
        assert!(reader.saved.is_none());
    }
    reader.source.respond(file_body(b"success"));
    reader.read(FILE, &args).await?;
    assert_eq!(reader.source.files, 9);
    Ok(())
}

#[tokio::test]
async fn backing_response_limit_and_opt_out_are_independent_of_page_size() -> Result<()> {
    let host = Host::new();
    let mut reader = host.reader(true);
    let args = file_args();
    let mut body = file_body(b"ok");
    body.resize(RETAIN_LIMIT + 1, b' '); // Valid, small output but large wire body.
    reader.source.respond(body);
    for _ in 0..2 {
        reader.read(FILE, &args).await?;
        assert!(reader.saved.is_none());
    }
    reader.source.respond(file_body(b"ok"));
    reader.read(FILE, &args).await?;
    reader.reuse = false;
    reader.read(FILE, &args).await?;
    assert!(reader.saved.is_none());
    reader.reuse = true;
    reader.read(FILE, &args).await?;
    assert_eq!(reader.source.files, 5);
    Ok(())
}

#[tokio::test]
async fn only_the_exact_pinned_route_can_hit() -> Result<()> {
    let host = Host::new();
    let mut reader = host.reader(true);
    reader.source.respond(file_body(b"text"));
    for changed in [
        json!({"commit": BASE, "path": "a b"}),
        json!({"commit": HEAD, "path": "A b"}),
    ] {
        reader.read(FILE, &file_args()).await?;
        assert!(reader.read(FILE, &changed).await.is_err());
        assert!(reader.saved.is_none());
    }
    assert_eq!(reader.source.files, 4);

    let args = json!({"base": BASE, "head": HEAD});
    reader.source.responses.insert(
        format!("compare/{BASE}...{HEAD}?per_page=1&page=1"),
        br#"{"files":[]}"#.to_vec(),
    );
    for changed in [
        json!({"base": HEAD, "head": HEAD}),
        json!({"base": BASE, "head": BASE}),
    ] {
        reader.read(COMPARE, &args).await?;
        assert!(reader.read(COMPARE, &changed).await.is_err());
        assert!(reader.saved.is_none());
    }
    assert_eq!(reader.source.comparisons, 4);

    for (name, invalid) in [
        (COMPARE, json!({"base": "main", "head": HEAD})),
        (FILE, json!({"commit": "HEAD", "path": "a b"})),
        (FILE, json!({"commit": HEAD, "path": "../a"})),
        (FILE, json!({"commit": HEAD, "path": "a b", "repo": "X/Y"})),
        ("record_review", json!({})),
    ] {
        assert!(reader.read(name, &invalid).await.is_err());
    }
    assert_eq!((reader.source.comparisons, reader.source.files), (4, 4));
    Ok(())
}

#[tokio::test]
async fn hits_still_validate_utf8_offsets_and_comparison_pages() -> Result<()> {
    let host = Host::new();
    let mut reader = host.reader(true);
    let text = "x".repeat(FILE_CHUNK - 1) + "é";
    reader.source.respond(file_body(text.as_bytes()));
    let mut args = file_args();
    let first = reader.read(FILE, &args).await?;
    assert_eq!(
        serde_json::from_str::<Value>(&first)?["next_offset"],
        11_999
    );
    args["offset"] = json!(11_999);
    let last = reader.read(FILE, &args).await?;
    assert_eq!(serde_json::from_str::<Value>(&last)?["content"], "é");
    args["offset"] = json!(12_000);
    assert!(reader.read(FILE, &args).await.is_err());
    assert!(reader.saved.is_none());
    assert_eq!(reader.source.files, 1);

    let mut files = vec![json!({"filename": "a"}); 300];
    files[5]["patch"] = json!("x".repeat(3001));
    reader.source.responses.insert(
        format!("compare/{BASE}...{HEAD}?per_page=1&page=1"),
        serde_json::to_vec(&json!({"files": files}))?,
    );
    let mut args = json!({"base": BASE, "head": HEAD});
    reader.read(COMPARE, &args).await?;
    args["page"] = json!(2);
    let second = reader.read(COMPARE, &args).await?;
    let v: Value = serde_json::from_str(&second)?;
    assert_eq!(v["possibly_truncated_at_github_limit"], true);
    assert_eq!(v["files"][0]["patch_omitted"], true);
    args["page"] = json!(61);
    assert!(reader.read(COMPARE, &args).await.is_err());
    assert!(reader.saved.is_none());
    assert_eq!(reader.source.comparisons, 1);
    Ok(())
}

#[tokio::test]
async fn late_completion_cannot_publish_into_a_replacement_session() -> Result<()> {
    let host = Host::new();
    let args = file_args();
    let mut old = host.reader(true);
    old.source.respond(file_body(b"old"));

    // Poll the first fetch to its yield point, then complete a new one first.
    let mut pending = Box::pin(old.read(FILE, &args));
    tokio::select! {
        biased;
        _ = &mut pending => panic!("expected a pending read"),
        _ = std::future::ready(()) => {}
    }
    let s = host.current.get().unwrap();
    host.current.set(Some(Scope {
        grant_generation: s.grant_generation + 1,
        ..s
    }));
    let mut new = host.reader(true);
    new.source.respond(file_body(b"new"));
    new.read(FILE, &args).await?;
    assert!(pending.await.is_err());
    assert!(old.saved.is_none());
    let out = new.read(FILE, &args).await?;
    assert_eq!(serde_json::from_str::<Value>(&out)?["content"], "new");
    assert_eq!((old.source.files, new.source.files), (1, 1));
    Ok(())
}

#[tokio::test]
async fn concurrent_revocation_or_expiry_discards_in_flight_bytes() {
    for revoke in [true, false] {
        let host = Host::new();
        let mut reader = host.reader(true);
        reader.source.respond(file_body(b"text"));
        let args = file_args();
        let (result, ()) = tokio::join!(
            biased;
            reader.read(FILE, &args),
            async {
                if revoke {
                    host.current.set(None);
                } else {
                    host.now.set(host.current.get().unwrap().valid_until);
                }
            }
        );
        assert!(result.is_err());
        assert_eq!(reader.source.files, 1);
        assert!(reader.saved.is_none());
    }
}
