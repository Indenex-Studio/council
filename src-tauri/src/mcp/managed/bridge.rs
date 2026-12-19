//! Single-owner Linux stdio transport. No caller-supplied RPC or stdin.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Stdio,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

#[derive(PartialEq, Clone)]
struct FileId(u64, u64, i64, i64);
fn identity(path: &Path) -> Result<FileId> {
    let m = fs::metadata(path)?;
    Ok(FileId(m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
}

/// Fixed, non-project cwd. Pin interpreter scripts as well as the executable.
#[derive(PartialEq, Clone)]
pub(super) struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    files: Vec<(PathBuf, FileId)>,
    home: PathBuf,
}
impl Launch {
    pub fn new(command: &str, args: &[String], home: &Path) -> Result<Self> {
        let program = Path::new(command);
        ensure!(
            program.is_absolute() && program.is_file(),
            "Configure an absolute Firefox MCP executable"
        );
        let resolved = program.canonicalize()?;
        let binary = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .context("Bad executable name")?;
        ensure!(
            !matches!(
                binary,
                "sh" | "bash"
                    | "dash"
                    | "zsh"
                    | "fish"
                    | "ksh"
                    | "env"
                    | "busybox"
                    | "sudo"
                    | "doas"
                    | "pkexec"
            ),
            "A shell or launcher cannot be a Firefox bridge"
        );
        if binary == "node" || binary == "nodejs" || binary.starts_with("python") {
            ensure!(
                args.first()
                    .map(Path::new)
                    .is_some_and(|p| p.is_absolute() && p.is_file()),
                "Use an absolute bridge script path"
            );
        }
        let mut files = vec![(program.to_owned(), identity(program)?)];
        for path in args
            .iter()
            .map(Path::new)
            .filter(|p| p.is_absolute() && p.is_file())
        {
            files.push((path.to_owned(), identity(path)?));
        }
        Ok(Self {
            program: program.to_owned(),
            args: args.to_vec(),
            files,
            home: home.to_owned(),
        })
    }
    fn check(&self) -> Result<()> {
        for (path, id) in &self.files {
            ensure!(identity(path)? == *id, "Bridge installation changed");
        }
        Ok(())
    }
}

// A missing label must never become a value that can match another failed read.
// Linux LSMs can terminate the label with a newline or NUL. Compare it verbatim.
fn security_label(read: std::io::Result<String>) -> Result<String> {
    let label = read.context("Cannot read Firefox bridge security label")?;
    let value = label.trim_end_matches(['\0', '\n']).trim();
    ensure!(
        !value.is_empty() && !value.contains('\0') && !value.eq_ignore_ascii_case("unknown"),
        "Invalid Firefox bridge security label"
    );
    Ok(label)
}

#[derive(PartialEq)]
struct Process {
    pid: u32,
    start: u64,
    security: Vec<String>,
}
impl Process {
    fn inspect(child: &mut Child, launch: &Launch) -> Result<Self> {
        launch.check()?;
        ensure!(child.try_wait()?.is_none(), "Firefox bridge exited");
        let pid = child.id().context("No Firefox bridge")?;
        let dir = PathBuf::from(format!("/proc/{pid}"));
        let stat = fs::read_to_string(dir.join("stat"))?;
        // Field 22, counting from field 3 after the parenthesized comm.
        let mut fields = stat
            .rsplit_once(')')
            .context("Missing process state")?
            .1
            .split_whitespace();
        let start = fields.nth(19).context("Missing process start")?.parse()?;
        ensure!(
            identity(&dir.join("exe"))? == launch.files[0].1
                && fs::read_link(dir.join("cwd"))? == Path::new("/"),
            "Bridge executable or cwd changed"
        );
        let mut argv = launch.program.as_os_str().as_encoded_bytes().to_vec();
        argv.push(0);
        for arg in &launch.args {
            argv.extend(arg.as_bytes());
            argv.push(0);
        }
        ensure!(
            fs::read(dir.join("cmdline"))? == argv,
            "Bridge argv changed"
        );
        let mut security: Vec<_> = fs::read_to_string(dir.join("status"))?
            .lines()
            .filter(|s| {
                [
                    "Uid:",
                    "Gid:",
                    "Groups:",
                    "Cap",
                    "Umask:",
                    "NoNewPrivs:",
                    "Seccomp:",
                    "Seccomp_filters:",
                ]
                .iter()
                .any(|k| s.starts_with(k))
            })
            .map(str::to_owned)
            .collect();
        for ns in ["user", "mnt", "net", "pid"] {
            security.push(
                fs::read_link(dir.join("ns").join(ns))?
                    .to_string_lossy()
                    .into_owned(),
            );
        }
        security.push(security_label(fs::read_to_string(
            dir.join("attr/current"),
        ))?);
        Ok(Self {
            pid,
            start,
            security,
        })
    }
}

/// Linux proc_maps_open pins the original mm_struct, not just a numeric pid.
/// Rewind on every check so seq_file cannot return bytes buffered before exec.
/// Once the address space is gone the old handle returns EOF, even for an
/// identical re-exec. Never reopen it or retain/log any mappings.
struct Image(fs::File);
impl Image {
    fn pin(pid: u32) -> Result<Self> {
        let file = fs::File::open(format!("/proc/{pid}/maps"))?;
        Ok(Self(file))
    }

    fn verify(&mut self) -> Result<()> {
        use std::io::{Read, Seek};
        self.0
            .rewind()
            .context("Cannot verify Firefox process image")?;
        self.0
            .read_exact(&mut [0u8; 1])
            .context("Firefox process image expired")
    }
}

pub(super) struct Bridge {
    image: Image,
    child: Child,
    process: Process,
    launch: Launch,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
    seq: u64,
    tools: Value,
}
impl Bridge {
    pub async fn start(launch: Launch) -> Result<Self> {
        launch.check()?;
        let mut child = Command::new(&launch.program)
            .args(&launch.args)
            .current_dir("/")
            .env_clear()
            .env("HOME", &launch.home)
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        // exec can close the spawn handshake before procfs exposes the argument block.
        // Wait only at startup, before any bytes are sent or identity is accepted.
        let pid = child.id().context("Missing bridge pid")?;
        for _ in 0..25 {
            if !fs::read(format!("/proc/{pid}/cmdline"))?.is_empty() {
                break;
            }
            ensure!(child.try_wait()?.is_none(), "Bridge exited during startup");
            tokio::time::sleep(std::time::Duration::from_millis(2)).await;
        }
        let image = Image::pin(pid)?;
        let process = Process::inspect(&mut child, &launch)?;
        let mut b = Self {
            image,
            input: child.stdin.take().unwrap(),
            output: BufReader::new(child.stdout.take().unwrap()),
            child,
            process,
            launch,
            seq: 0,
            tools: Value::Null,
        };
        let init = b
            .request(
                "initialize",
                json!({
                    "protocolVersion":"2025-06-18", "capabilities":{},
                    "clientInfo":{"name":"Council","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        ensure!(
            init["capabilities"]["tools"].is_object()
                && matches!(
                    init["protocolVersion"].as_str(),
                    Some("2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25")
                ),
            "Incompatible Firefox bridge"
        );
        b.input
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
            .await?;
        b.tools = b.catalog().await?;
        Ok(b)
    }

    async fn catalog(&mut self) -> Result<Value> {
        let result = self.request("tools/list", json!({})).await?;
        let list = result["tools"].as_array().context("No Firefox tool list")?;
        ensure!(
            result["nextCursor"].is_null(),
            "Incomplete Firefox tool list"
        );
        for name in ["tabs_context_mcp", "get_text", "read_page"] {
            ensure!(
                list.iter().filter(|tool| tool["name"] == name).count() == 1,
                "Missing or duplicate Firefox tool {name}"
            );
        }
        Ok(result["tools"].clone())
    }
    fn verify(&mut self) -> Result<()> {
        ensure!(
            Process::inspect(&mut self.child, &self.launch)? == self.process,
            "Bridge security context changed"
        );
        self.image.verify()
    }
    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.verify()?;
        self.seq += 1;
        let msg = json!({"jsonrpc":"2.0","id":self.seq,"method":method,"params":params});
        self.input.write_all(format!("{msg}\n").as_bytes()).await?;
        let mut line = Vec::new();
        (&mut self.output)
            .take(1024 * 1024)
            .read_until(b'\n', &mut line)
            .await?;
        ensure!(
            line.last() == Some(&b'\n'),
            "Missing or oversized bridge reply"
        );
        let reply: Value = serde_json::from_slice(&line)?;
        ensure!(
            reply["jsonrpc"] == "2.0"
                && reply["id"] == self.seq
                && reply.get("error").is_none()
                && reply["result"].is_object()
                && reply["result"].get("isError").map_or(true, |e| e == false),
            "Unexpected bridge reply"
        );
        self.verify()?;
        Ok(reply["result"].clone())
    }
    async fn tab(&mut self, tab: u64, domain: &str) -> Result<url::Url> {
        let r = self
            .request(
                "tools/call",
                json!({"name":"tabs_context_mcp","arguments":{"createIfEmpty":false}}),
            )
            .await?;
        let data = match r.get("structuredContent") {
            Some(v) => v.clone(),
            None => serde_json::from_str(
                r["content"][0]["text"]
                    .as_str()
                    .context("No tab metadata")?,
            )?,
        };
        let tabs = data["tabs"].as_array().context("Expected Firefox tabs")?;
        ensure!(
            tabs.iter().all(|t| t.get("id").is_none()
                || t.get("tabId").is_none()
                || t["id"] == t["tabId"]),
            "Ambiguous Firefox tab identity"
        );
        let mut matches = tabs.iter().filter(|t| {
            t.get("id")
                .or_else(|| t.get("tabId"))
                .and_then(Value::as_u64)
                == Some(tab)
        });
        let t = matches.next().context("Tab unavailable")?;
        let url = url::Url::parse(t["url"].as_str().context("No tab URL")?)?;
        ensure!(
            matches.next().is_none()
                && url.scheme() == "https"
                && url.host_str() == Some(domain)
                && url.port().is_none()
                && url.username().is_empty()
                && url.password().is_none(),
            "Tab outside approved HTTPS origin"
        );
        Ok(url)
    }
    pub async fn read(&mut self, tab: u64, domain: &str, op: Operation) -> Result<String> {
        ensure!(self.catalog().await? == self.tools, "Firefox tools changed");
        let before = self.tab(tab, domain).await?;
        let r = self
            .request("tools/call", json!({"name":op,"arguments":{"tabId":tab}}))
            .await?;
        ensure!(
            self.tab(tab, domain).await? == before,
            "Tab navigated during read"
        );
        let content = r["content"].as_array().context("Expected text")?;
        ensure!(!content.is_empty(), "Missing text");
        Ok(content
            .iter()
            .map(|c| {
                ensure!(c["type"] == "text", "Expected text");
                c["text"].as_str().context("Missing text")
            })
            .collect::<Result<Vec<_>>>()?
            .join("\n"))
    }
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    GetText,
    ReadPage,
}

#[cfg(test)]
mod tests {
    use super::security_label;
    use std::io::{Error, ErrorKind};

    #[test]
    fn t74_unreadable_or_unknown_security_labels_cannot_establish_identity() {
        for kind in [
            ErrorKind::PermissionDenied,
            ErrorKind::NotFound,
            ErrorKind::InvalidData,
            ErrorKind::Other,
        ] {
            for _ in 0..2 {
                assert!(security_label(Err(Error::from(kind))).is_err());
            }
        }
        for value in ["", " \n", "\0", "unknown\0", "a\0b"] {
            assert!(security_label(Ok(value.into())).is_err());
        }
        for label in ["kernel\0", "unconfined\n", "profile (enforce)"] {
            assert_eq!(security_label(Ok(label.into())).unwrap(), label);
        }
    }
}
