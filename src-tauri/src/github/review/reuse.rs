//! Offline T215 replay. Only synthetic responses enter this transport.
use super::*;
use std::collections::HashMap;

const BASE: &str = "7c9a3479147d88c45d78f40d99be3422bbfe44b5";
const HEAD: &str = "6100034d5ae56d49ed46d9d32964db4b0dc84d05";
const COMPARE: &str = "github_compare";
const FILE: &str = "github_file_at_commit";
const BRANCH: &str = "github_branch_head";

#[derive(Default)]
struct Fake {
    responses: HashMap<String, Vec<u8>>,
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

async fn replay() -> Result<(Vec<String>, Fake)> {
    let mut remote = Fake::default();
    let mut files = Vec::new();
    for (index, (path, size)) in BLOBS.into_iter().enumerate() {
        files.push(json!({"filename": path, "status": "modified"}));
        remote.responses.insert(
            format!("contents/{path}?ref={HEAD}"),
            file_body(&vec![b'a' + index as u8; size]),
        );
    }
    remote.responses.insert(
        format!("compare/{BASE}...{HEAD}?per_page=1&page=1"),
        serde_json::to_vec(&json!({"files": files, "merge_base_commit": {"sha": BASE}}))?,
    );

    let mut pages = Vec::new();
    let mut paths = Vec::new();
    let mut page = Some(1);
    while let Some(n) = page {
        let args = json!({"base": BASE, "head": HEAD, "page": n});
        let output = read_from(&mut remote, COMPARE, &args).await?;
        let v: Value = serde_json::from_str(&output)?;
        for file in v["files"].as_array().unwrap() {
            paths.push(file["filename"].as_str().unwrap().to_owned());
        }
        page = v["next_page"].as_u64();
        pages.push(output);
    }
    assert_eq!(paths, BLOBS.map(|(path, _)| path));

    let mut covered = 0;
    for (path, (_, size)) in paths.iter().zip(BLOBS) {
        let mut offset = Some(0);
        let mut received = 0;
        while let Some(start) = offset {
            assert_eq!(start, received as u64);
            let args = json!({"commit": HEAD, "path": path, "offset": start});
            let output = read_from(&mut remote, FILE, &args).await?;
            let v: Value = serde_json::from_str(&output)?;
            received += v["content"].as_str().unwrap().len();
            offset = v["next_offset"].as_u64();
            pages.push(output);
        }
        assert_eq!(received, size);
        covered += received;
    }
    assert_eq!(covered, 354_215);
    assert_eq!(pages.len(), 39);
    Ok((pages, remote))
}

#[tokio::test]
async fn t215_direct_requests() -> Result<()> {
    let (_, direct) = replay().await?;
    assert_eq!((direct.comparisons, direct.files), (3, 36));
    Ok(())
}

#[tokio::test]
async fn branch_lookups_are_live_and_validate_the_response() -> Result<()> {
    let mut remote = Fake::default();
    let args = json!({"branch": "main"});
    for sha in [BASE, HEAD] {
        remote.responses.insert("branches/main".into(), sha.into());
        let out = read_from(&mut remote, BRANCH, &args).await?;
        assert_eq!(serde_json::from_str::<Value>(&out)?["sha"], sha);
    }
    remote
        .responses
        .insert("branches/main".into(), b"bad".to_vec());
    assert!(read_from(&mut remote, BRANCH, &args).await.is_err());
    assert!(read_from(&mut remote, BRANCH, &json!({"branch": "../x"}))
        .await
        .is_err());
    assert_eq!(remote.branches, 3);
    Ok(())
}
