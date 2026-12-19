//! Inbound only. The trusted source of identity is the running cloud process's
//! thread, never a project, path or token supplied in the command output.
use super::{private, Grant, Owner};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::path::Path;

pub(crate) const MARKER: &str = "COUNCIL_FILE_V1";
pub(crate) const GUIDE: &str = "
- Never commit, push or paste private artifacts into chat, Knowledge or issues. Only if explicitly asked to transfer one, the existing cloud CLI stream can carry small files (4 MiB maximum). It has no Council MCP or direct file access. Use a local script to print one line per successful command invocation, with space-separated fields:
COUNCIL_FILE_V1 BASENAME TOTAL_BYTES LOWERCASE_SHA256 BYTE_OFFSET STANDARD_BASE64 COUNCIL_FILE_V1
Use a simple ASCII basename (letters, digits, dot, underscore, dash, starting alphanumeric). Split the file into consecutive 3072-byte chunks starting at 0, last chunk may be shorter. Repeat the full file size and SHA-256 for every chunk. No wrapping or other output. Never put bytes in command arguments. Report the name, size and digest only. Delivery requires intact streamed command output. If unavailable or impractical, report the limitation. Do not publish a fallback.
";

/// Marker-bearing events are consumed before event persistence, including bad frames.
/// Do not accept text from assistant messages, tool input or a failed command.
pub(crate) fn ingest(data: &Path, project: &str, thread: &str, line: &str) -> Result<Option<String>> {
    let event: Value = serde_json::from_str(line).context("invalid stream event")?;
    let item = &event["item"];
    if event["type"] != "item.completed" || !matches!(item["type"].as_str(),Some("commandExecution"|"command_execution")) {
        return Ok(None);
    }
    let output = item["aggregated_output"].as_str().or_else(|| item["aggregatedOutput"].as_str()).unwrap_or("");
    if !output.contains(MARKER) { return Ok(None) }
    ensure!(item["status"] == "completed" && item["exit_code"].as_i64().or_else(|| item["exitCode"].as_i64()) == Some(0), "unsuccessful command");
    ensure!(output.len() <= 4500, "oversized cloud frame");
    let fields: Vec<_> = output.split_ascii_whitespace().collect();
    let [start,name,size,sha,pos,bytes,end] = fields.as_slice() else { anyhow::bail!("incomplete cloud frame") };
    ensure!(*start == MARKER && *end == MARKER, "invalid frame");
    let size: u64 = size.parse()?;
    let pos: u64 = pos.parse()?;
    ensure!(size <= 4 * 1024 * 1024 && pos < size && pos % 3072 == 0, "invalid cloud offset or length");
    let expected = (size-pos).min(3072);
    use base64::{engine::general_purpose::STANDARD, Engine};
    ensure!(STANDARD.decode(*bytes)?.len() as u64 == expected, "truncated frame");
    let info = private::FileInfo { name: name.to_string(), size, sha256: sha.to_string() };
    let source = Grant { owner: Owner::Worker, project_id: project.into(), thread_id: thread.into() };
    let result = private::put(&mut private::open(data)?, &source, &info, pos, bytes)?;
    if result["complete"] == true && pos + expected == size {
        return Ok(Some(format!("Verified private worker artifact {} ({} bytes, SHA-256 {}, id {})",
            info.name, size, info.sha256, result["id"])));
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::json;
    use sha2::{Digest,Sha256};

    #[test]
    fn cloud_exec_to_local_binary() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data: Vec<u8> = (0..134232).map(|i| i as u8).collect();
        let sha = format!("{:x}",Sha256::digest(&data));
        let send = |i: usize, bytes: &[u8], status: &str| {
            let output = format!("{MARKER} change.patch 134232 {sha} {} {} {MARKER}\n",i*3072,STANDARD.encode(bytes));
            let event = json!({"type":"item.completed","item":{"type":"command_execution","exit_code":0,"status":status,"aggregated_output":output}});
            ingest(dir.path(),"p","cloud",&event.to_string())
        };
        assert!(send(0,&data[..3072],"failed").is_err());
        assert!(send(0,&data[..100],"completed").is_err());
        assert!(send(1,&data[3072..6144],"completed").is_err());
        for (i,part) in data.chunks(3072).enumerate() {
            assert_eq!(send(i,part,"completed")?.is_some(), (i+1)*3072 >= data.len());
        }
        let db = private::open(dir.path())?;
        let g = Grant { owner:Owner::Coordinator, project_id:"p".into(), thread_id:"c".into() };
        let files = private::list(&db,&g,None,0)?;
        let id = files[0]["id"].as_str().unwrap();
        let mut copy = Vec::new();
        while copy.len() < data.len() {
            let frame = private::get(&db,&g,id,copy.len() as u64)?;
            copy.extend(STANDARD.decode(frame["data"].as_str().unwrap())?);
        }
        assert_eq!(copy,data);
        Ok(())
    }
}
