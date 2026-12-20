//! Project review reads. Only the three fixed routes below reach gh.
use super::{a, check_repo, enabled, gh_command, AppState};
use anyhow::{bail, ensure, Context, Result};
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;

const MAX_RESPONSE: u64 = 8 * 1024 * 1024;
const PAGE_SIZE: usize = 5;
const FILE_CHUNK: usize = 12_000;

#[cfg(test)]
mod reuse;

fn validate_repo(repo: &str) -> Result<()> {
    check_repo(repo)?;
    ensure!(
        repo.len() <= 140 && !repo.split('/').any(|s| matches!(s, "." | "..")),
        "Invalid project repository"
    );
    Ok(())
}

async fn request(st: &AppState, repo: &str, route: &str, branch: Option<&str>) -> Result<Option<Vec<u8>>> {
    enabled(st)?;
    validate_repo(repo)?;
    let endpoint = format!("repos/{repo}/{route}");
    let mut args = a(&["api", &endpoint]);
    if let Some(name) = branch {
        // gh follows rename redirects. Only emit a SHA for the exact requested name.
        args.extend(["-q".into(), format!("select(.name == {}) | .commit.sha", json!(name))]);
    }
    args.extend(a(&["--hostname", "github.com", "--method", "GET"]));
    let mut cmd = gh_command(st, &args)?;
    // Don't expose CLI diagnostics or buffer an unlimited diff. kill_on_drop also covers timeout.
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).env_remove("GH_DEBUG");
    tokio::time::timeout(Duration::from_secs(90), async {
        let mut child = cmd.spawn()?;
        let mut bytes = Vec::new();
        let limit = if branch.is_some() { 4096 } else { MAX_RESPONSE };
        let mut stdout = child.stdout.take().unwrap().take(limit + 1);
        let mut stderr = child.stderr.take().unwrap().take(4097);
        let mut diagnostics = Vec::new();
        tokio::try_join!(stdout.read_to_end(&mut bytes), stderr.read_to_end(&mut diagnostics))?;
        ensure!(diagnostics.len() <= 4096, "GitHub diagnostics exceeded limit");
        ensure!(
            bytes.len() <= limit as usize,
            "GitHub response exceeds {limit} bytes; review incomplete"
        );
        if !child.wait().await?.success() {
            let message = String::from_utf8_lossy(&diagnostics);
            if message.trim() == "Branch not found" || message.trim_end().ends_with("(HTTP 404)") {
                return Ok(None);
            }
            if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
                if v["status"] == "404" || v["message"] == "Branch not found" {
                    return Ok(None);
                }
            }
            bail!("GitHub read failed; check repository access and rate limits");
        }
        Ok(Some(bytes))
    })
    .await
    .context("GitHub read timed out")?
}

// Keep mutable lookups separate from the two full-SHA routes. Production always
// uses GitHub directly. The offline replay uses the same validation and paging.
trait Transport {
    async fn branch(&mut self, name: &str) -> Result<Option<Vec<u8>>>;
    async fn pinned(&mut self, route: &str) -> Result<Option<Vec<u8>>>;
}

struct GitHub<'a> {
    st: &'a AppState,
    repo: &'a str,
}

impl Transport for GitHub<'_> {
    async fn branch(&mut self, name: &str) -> Result<Option<Vec<u8>>> {
        request(self.st, self.repo, &format!("branches/{name}"), Some(name)).await
    }

    async fn pinned(&mut self, route: &str) -> Result<Option<Vec<u8>>> {
        request(self.st, self.repo, route, None).await
    }
}

async fn get(source: &mut impl Transport, route: &str) -> Result<Option<Value>> {
    source
        .pinned(route)
        .await?
        .map(|bytes| serde_json::from_slice(&bytes))
        .transpose()
        .map_err(Into::into)
}

fn sha(s: &str) -> Result<&str> {
    ensure!(
        s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "Expected a full commit SHA"
    );
    Ok(s)
}

pub(super) async fn branch_head(st: &AppState, repo: &str, branch: &str) -> Result<Option<String>> {
    resolve_branch(&mut GitHub { st, repo }, branch).await
}

async fn resolve_branch(source: &mut impl Transport, branch: &str) -> Result<Option<String>> {
    ensure!(
        branch.len() <= 255
            && !branch.starts_with('-')
            && !branch.contains("..")
            && branch.split('/').all(|s| !s.is_empty()
                && !s.starts_with('.')
                && !s.ends_with('.')
                && !s.ends_with(".lock")
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
        "Invalid branch name"
    );
    let Some(bytes) = source.branch(branch).await? else {
        return Ok(None);
    };
    Ok(Some(sha(std::str::from_utf8(&bytes)?.trim())?.into()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branch {
    branch: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    base: String,
    head: String,
    #[serde(default = "first_page")]
    page: usize,
}

fn first_page() -> usize {
    1
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    commit: String,
    path: String,
    #[serde(default)]
    offset: usize,
}

pub async fn read(st: &AppState, repo: &str, name: &str, args: &Value) -> Result<String> {
    read_from(&mut GitHub { st, repo }, name, args).await
}

async fn read_from(source: &mut impl Transport, name: &str, args: &Value) -> Result<String> {
    ensure!(
        args.is_object() && args.to_string().len() <= 4096,
        "Expected a review request up to 4 KiB"
    );
    let result = match name {
        "github_branch_head" => {
            let Branch { branch } = serde_json::from_value(args.clone())?;
            let head = resolve_branch(source, &branch)
                .await?
                .context("Branch not found")?;
            json!({"branch": branch, "sha": head})
        }
        "github_compare" => {
            let Compare { base, head, page } = serde_json::from_value(args.clone())?;
            ensure!((1..=60).contains(&page), "Expected page 1–60");
            // GitHub only sends files on commit page one, up to 300. Page those files locally.
            let route = format!("compare/{}...{}?per_page=1&page=1", sha(&base)?, sha(&head)?);
            let v = get(source, &route).await?.context("Comparison not found")?;
            let files = v["files"].as_array().context("Missing comparison files")?;
            let start = (page - 1) * PAGE_SIZE;
            ensure!(start == 0 || start < files.len(), "No such file page");
            let mut changes = vec![];
            for f in files.iter().skip(start).take(PAGE_SIZE) {
                let patch = f["patch"].as_str();
                let shown = patch.filter(|p| p.len() <= 3000);
                changes.push(json!({
                    "filename": f["filename"].as_str().context("Missing filename")?,
                    "previous_filename": f["previous_filename"], "status": f["status"],
                    "additions": f["additions"], "deletions": f["deletions"],
                    "patch": shown, "patch_omitted": shown.is_none()
                }));
            }
            let next = (start + PAGE_SIZE < files.len()).then_some(page + 1);
            json!({"base":base, "head":head, "merge_base":v["merge_base_commit"]["sha"],
                "total_commits":v["total_commits"], "files":changes, "page":page, "next_page":next,
                "possibly_truncated_at_github_limit":files.len() >= 300})
        }
        "github_file_at_commit" => {
            let File { commit, path, offset } = serde_json::from_value(args.clone())?;
            ensure!(
                offset <= 1_048_576
                    && path.len() <= 1024
                    && !path.starts_with('-')
                    && path.split('/').all(|s| !matches!(s, "" | "." | ".."))
                    && path.bytes().all(|b| b.is_ascii_alphanumeric() || b"/-_. ".contains(&b)),
                "Invalid file path or offset"
            );
            let route = format!("contents/{}?ref={}", path.replace(' ', "%20"), sha(&commit)?);
            let v = get(source, &route).await?.context("File not found")?;
            ensure!(v["type"] == "file" && v["encoding"] == "base64", "Expected a text file up to 1 MiB");
            let raw = v["content"].as_str().context("Missing file content")?.replace(['\r', '\n'], "");
            let bytes = base64::engine::general_purpose::STANDARD.decode(raw)?;
            ensure!(
                bytes.len() <= 1_048_576 && v["size"] == bytes.len() && !bytes.contains(&0),
                "Binary, oversized or incomplete file"
            );
            let text = std::str::from_utf8(&bytes).context("Expected UTF-8 text")?;
            ensure!(text.is_char_boundary(offset), "Invalid UTF-8 byte offset");
            let mut end = (offset + FILE_CHUNK).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            json!({"path":path, "commit":commit, "content":&text[offset..end], "offset":offset,
                "truncated":end < text.len(), "next_offset":(end < text.len()).then_some(end)})
        }
        _ => bail!("Unknown review read"),
    };
    let out = result.to_string();
    ensure!(out.len() <= 32_768, "Encoded page exceeds 32 KiB; review incomplete");
    Ok(out)
}
