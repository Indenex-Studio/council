//! The stdio helper runs beside the CLI, including on an SSH device. Keep bytes on the
//! existing private socket. The CLI receives only a receipt or a verified local path.
use super::{private::*, Grant};
use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::OpenOptions;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Frame {
    Put { file: FileInfo, offset: u64, data: String },
    Get { id: String, offset: u64 },
}

pub(super) fn receive(root: &Path, g: &Grant, frame: Value) -> Result<Value> {
    let mut db = open(root)?;
    match serde_json::from_value(frame)? {
        Frame::Put { file, offset, data } => put(&mut db,g,&file,offset,&data),
        Frame::Get { id, offset } => get(&db,g,&id,offset),
    }
}

fn upload(root: &Path, name: &str, mut send: impl FnMut(Value) -> Result<Value>) -> Result<Value> {
    ensure!(valid_name(name), "use a plain filename inside .council-tmp");
    // Pin both directories. A worker swapping either for a symlink cannot redirect the read.
    use std::os::fd::AsRawFd;
    let pin = |path: &Path| OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path);
    let pinned = pin(root)?;
    let scratch = pin(&Path::new("/proc/self/fd").join(pinned.as_raw_fd().to_string()).join(crate::projects::WORKER_TMP))?;
    let source = Path::new("/proc/self/fd").join(scratch.as_raw_fd().to_string()).join(name);
    let mut file = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(source)?;
    let meta = file.metadata()?;
    ensure!(meta.is_file() && meta.nlink() == 1 && meta.len() <= LIMIT, "expected a regular file with one link up to 512 MiB");
    let mut hash = Sha256::new();
    let mut buf = vec![0;BLOCK];
    let mut size = 0u64;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 { break }
        size += n as u64;
        ensure!(size <= LIMIT, "file grew past size limit");
        hash.update(&buf[..n]);
    }
    ensure!(size == meta.len(), "file changed while hashing");
    let info = FileInfo { name: name.into(), size, sha256: format!("{:x}", hash.finalize()) };
    let mut offset = 0;
    loop {
        file.seek(SeekFrom::Start(offset))?;
        let bytes = &mut buf[..BLOCK.min((size-offset) as usize)];
        file.read_exact(bytes)?;
        let reply = send(json!({"op":"put","file":info,"offset":offset,"data":STANDARD.encode(bytes)}))?;
        let next = reply["offset"].as_u64().context("missing offset")?;
        if reply["complete"] == true {
            ensure!(next == size, "short upload");
            return Ok(json!({"id":reply["id"],"file":info}));
        }
        ensure!(next > offset && next < size, "invalid upload offset");
        offset = next;
    }
}

pub(super) fn download(data: &Path, id: &str, mut send: impl FnMut(Value) -> Result<Value>) -> Result<Value> {
    let mut reply = send(json!({"op":"get","id":id,"offset":0}))?;
    let info: FileInfo = serde_json::from_value(reply["file"].clone())?;
    ensure!(valid_name(&info.name) && info.size <= LIMIT, "invalid file descriptor");
    let dir = directory(data,"worker-downloads")?;
    let key = uuid::Uuid::new_v4();
    let tmp = dir.join(format!(".{key}"));
    let dest = dir.join(format!("{key}-{}",info.name));
    let mut file = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
    let result = (|| -> Result<Value> {
        let mut hash = Sha256::new();
        let mut offset = 0u64;
        loop {
            let bytes = STANDARD.decode(reply["data"].as_str().context("missing bytes")?)?;
            offset += bytes.len() as u64;
            ensure!(bytes.len() <= BLOCK && offset <= info.size && (!bytes.is_empty() || info.size == 0), "invalid block");
            file.write_all(&bytes)?;
            hash.update(bytes);
            if offset == info.size { break }
            reply = send(json!({"op":"get","id":id,"offset":offset}))?;
        }
        ensure!(format!("{:x}",hash.finalize()) == info.sha256, "download SHA-256 mismatch");
        file.sync_all()?;
        std::fs::hard_link(&tmp,&dest)?;
        Ok(json!({"id":id,"file":info,"path":dest}))
    })();
    let _ = std::fs::remove_file(tmp);
    result
}

pub(super) fn intercept(msg: &Value, relay: impl Fn(Value) -> Value) -> Option<Value> {
    let p = &msg["params"];
    if msg["method"] != "tools/call" { return None }
    let name = p["name"].as_str()?;
    if !matches!(name,"upload_worker_artifact"|"download_worker_artifact") { return None }
    let send = |params: Value| -> Result<Value> {
        let reply = relay(json!({"jsonrpc":"2.0","id":msg["id"],"method":"council/artifact","params":params}));
        ensure!(reply["error"].is_null(), "{}", reply["error"]["message"].as_str().unwrap_or("transfer failed"));
        Ok(reply["result"].clone())
    };
    let result = (|| -> Result<Value> {
        if name == "upload_worker_artifact" {
            let path = std::env::var("COUNCIL_WORKTREE").context("no worker root")?;
            let root = crate::node::expand(&path);
            ensure!(root.is_absolute() && root.symlink_metadata()?.is_dir(), "invalid worktree");
            upload(&root,p["arguments"]["name"].as_str().context("missing name")?,send)
        } else {
            let paths = crate::paths::Paths::from_env()?;
            std::fs::create_dir_all(&paths.data)?;
            download(&paths.data,p["arguments"]["id"].as_str().context("missing id")?,send)
        }
    })();
    let (error,text) = match result {
        Ok(v) => (false,v.to_string()),
        Err(e) => (true,format!("{e:#}")),
    };
    Some(json!({"jsonrpc":"2.0","id":msg["id"],"result":{"isError":error,"content":[{"type":"text","text":text}]}}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::Owner;

    #[tokio::test]
    async fn frame_authentication_and_session_expiry() -> Result<()> {
        use crate::{mcp::handle_line, paths::Paths, state::AppState, store::Store};
        let dir = tempfile::tempdir()?;
        let paths = Paths::under(dir.path());
        paths.ensure()?;
        let st = std::sync::Arc::new(AppState::new(paths, Store::in_memory()?, Default::default()));
        let writer = Grant { owner: Owner::Worker, project_id: "p".into(), thread_id: "writer".into() };
        let token = st.grants.issue(writer.clone());
        let frame = |key: &str, params: Value| {
            json!({"token":key,"msg":{"id":1,"method":"council/artifact","params":params}}).to_string()
        };
        let put = json!({"op":"put","offset":0,"data":"YWJj","file":{
            "name":"notes.txt","size":3,"sha256":format!("{:x}",Sha256::digest(b"abc"))
        }});
        assert_eq!(handle_line(&st,&frame("invalid",put.clone())).await["error"]["code"],-32001);
        let mut forged = put.clone();
        forged["project_id"] = json!("other");
        assert_eq!(handle_line(&st,&frame(&token,forged)).await["error"]["code"],-32002);
        let saved = handle_line(&st,&frame(&token,put)).await;
        assert_eq!(saved["result"]["complete"],true);
        let get = json!({"op":"get","offset":0,"id":saved["result"]["id"]});
        st.grants.revoke_thread("writer");
        assert_eq!(handle_line(&st,&frame(&token,get.clone())).await["error"]["code"],-32001);
        let reader = st.grants.issue(Grant { owner:Owner::Coordinator, thread_id:"c".into(), ..writer });
        assert_eq!(handle_line(&st,&frame(&reader,get)).await["result"]["data"],"YWJj");
        Ok(())
    }

    #[test]
    fn remote_roundtrip_after_worker_is_gone() -> Result<()> {
        let server = tempfile::tempdir()?;
        let device = tempfile::tempdir()?;
        let local = tempfile::tempdir()?;
        let writer = Grant { project_id:"p".into(), thread_id:"w".into(), owner:Owner::Worker };
        let reader = Grant { owner:Owner::Coordinator, thread_id:"c".into(), ..writer.clone() };
        let bytes: Vec<u8> = (0..BLOCK+134232).map(|i| i as u8).collect();
        let scratch = device.path().join(crate::projects::WORKER_TMP);
        std::fs::create_dir(&scratch)?;
        std::fs::write(scratch.join("model.bin"),&bytes)?;
        std::os::unix::fs::symlink("model.bin",scratch.join("link"))?;
        assert!(upload(device.path(),"link", |_| unreachable!()).is_err());
        let receipt = upload(device.path(),"model.bin",|p| receive(server.path(),&writer,p))?;
        drop(device);
        let id = receipt["id"].as_str().unwrap();
        let result = download(local.path(),id,|p| receive(server.path(),&reader,p))?;
        assert_eq!(std::fs::read(result["path"].as_str().unwrap())?,bytes);
        assert!(download(local.path(),id,|p| {
            let mut v = receive(server.path(),&reader,p)?;
            v["data"] = json!(STANDARD.encode(vec![0u8;BLOCK]));
            Ok(v)
        }).is_err());
        assert_eq!(std::fs::read_dir(local.path().join("worker-downloads"))?.count(),1);
        Ok(())
    }
}
