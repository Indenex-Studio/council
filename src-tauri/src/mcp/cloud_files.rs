//! Inbound only. The trusted source of identity is the running cloud process's
//! thread, never a project, path or token supplied in the command output.
use super::{private, Grant};
use anyhow::{ensure, Context, Result};

pub(crate) const MARKER: &str = "COUNCIL_FILE_V1";
pub(crate) const GUIDE: &str = "\n- Never publish private artifacts or paste their contents into chat or Knowledge. Follow Council's private capture instructions before ending the turn.\n";

/// Accept only a chunk from the pinned manifest of a successful sender event.
pub(super) fn ingest(db: &mut rusqlite::Connection, source: &Grant, files: &[private::FileInfo], output: &str) -> Result<()> {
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
    let info = files.iter().find(|f| f.name == *name && f.size == size && f.sha256 == *sha)
        .context("frame does not match manifest")?;
    private::stage_cloud(db, source, info, pos, bytes)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::{capture,Owner};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::json;
    use sha2::{Digest,Sha256};

    #[test]
    fn cloud_exec_to_local_binary() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let data: Vec<u8> = (0..134232).map(|i| i as u8).collect();
        let sha = format!("{:x}",Sha256::digest(&data));
        let c = capture::begin(dir.path(),"p","cloud")?;
        let ticket = c.prompt("main")?.lines().find_map(|s| s.strip_prefix("Council private capture ticket ").map(str::to_owned)).unwrap();
        let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"b".repeat(40),
            "files":[{"name":"changes.patch","size":data.len(),"sha256":sha}]}))?;
        let send = |i: usize, bytes: &[u8], status: &str| {
            let mut output = format!("COUNCIL_FILE_V2 {ticket} manifest {} COUNCIL_FILE_V2\n{MARKER} changes.patch 134232 {sha} {} {} {MARKER}\n",STANDARD.encode(&raw),i*3072,STANDARD.encode(bytes));
            if (i+1)*3072 >= data.len() {
                output.push_str(&format!("COUNCIL_FILE_V2 {ticket} end {:x} COUNCIL_FILE_V2\n",Sha256::digest(&raw)));
            }
            let event = json!({"type":"item.completed","item":{"type":"command_execution","exit_code":0,"status":status,"aggregated_output":output}});
            c.event(&event.to_string())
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
