use super::*;
use serde_json::json;
use std::process::Command;

fn event(output: &str) -> String {
    json!({"type":"item.completed","item":{"type":"command_execution","status":"completed",
        "exit_code":0,"aggregated_output":output}}).to_string()
}

fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git").current_dir(repo)
        .args(["-c","user.name=Indenex","-c","user.email=15364122+Indenex@users.noreply.github.com",
               "-c","commit.gpgsign=false","-c","core.hooksPath=/dev/null"])
        .args(args).output().unwrap();
    assert!(out.status.success(), "{}",String::from_utf8_lossy(&out.stderr));
    out.stdout
}

#[test]
fn unpublished_patch_survives_restart_and_workspace_loss() -> Result<()> {
    let host = tempfile::tempdir()?;
    let cloud = tempfile::tempdir()?;
    let repo = cloud.path();
    git(repo,&["init","-q","-b","main"]);
    git(repo,&["commit","--allow-empty","-qm","base"]);
    git(repo,&["switch","-qc","unpublished"]);
    let bytes: Vec<u8> = (0..384u32).flat_map(|i| Sha256::digest(i.to_le_bytes()).to_vec()).collect();
    std::fs::write(repo.join("binary.dat"),&bytes)?;
    git(repo,&["add","binary.dat"]);
    git(repo,&["commit","-qm","binary"]);
    let expected = git(repo,&["diff","--binary","--full-index","main","HEAD","--"]);
    assert!(expected.len() > 3072);
    std::fs::create_dir(repo.join(".council-tmp"))?;
    std::fs::write(repo.join(".council-tmp/results.log"),b"benchmark\n")?;
    let c = begin(host.path(),"project","worker")?;
    let ticket = c.ticket.clone();
    let send = |start: &str,count: &str| {
        let output = Command::new("python3").current_dir(repo)
            .args(["-B","-c",SENDER,&ticket,"main",start,count,"results.log"]).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let first = send("0","1");
    assert!(c.event(&event(&first))?.is_none());
    assert!(!can_close(host.path(),"project","worker",true)?);
    assert!(!can_close(host.path(),"other","worker",true)?);
    drop(c);
    let resumed = pending(host.path(),"project","worker")?.unwrap();
    assert_eq!(resumed.ticket,ticket);
    assert!(resumed.prompt("main")?.contains(" 1 4 for the first invocation"));
    let rest = send("1","12");
    let last = rest.lines().last().unwrap();
    assert!(resumed.event(&event(&format!("{}\n{last}",rest.lines().next().unwrap()))).is_err());
    assert!(!resumed.acknowledged()?);
    assert!(resumed.event(&event(&rest[..rest.len()-6])).is_err());
    assert!(!resumed.acknowledged()?);
    assert!(resumed.event(&event(&rest))?.is_some());
    drop(cloud);
    drop(resumed);
    assert!(pending(host.path(),"project","worker")?.is_none());
    assert!(can_close(host.path(),"project","worker",true)?);
    let db = private::open(host.path())?;
    let reader = Grant { owner:Owner::Coordinator, project_id:"project".into(),thread_id:"coordinator".into() };
    let files = private::list(&db,&reader,None,0)?;
    let files = files.as_array().unwrap();
    assert_eq!(files.len(),2);
    let patch = files.iter().find(|v| v["file"]["name"] == "changes.patch").unwrap();
    let mut recovered = vec![];
    while recovered.len() < expected.len() {
        let v = private::get(&db,&reader,patch["id"].as_str().unwrap(),recovered.len() as u64)?;
        recovered.extend(STANDARD.decode(v["data"].as_str().unwrap())?);
    }
    assert_eq!(recovered,expected);
    let local = tempfile::tempdir()?;
    git(local.path(),&["init","-q"]);
    let path = host.path().join("review.patch");
    std::fs::write(&path,&recovered)?;
    git(local.path(),&["apply",path.to_str().unwrap()]);
    assert_eq!(std::fs::read(local.path().join("binary.dat"))?,bytes);
    Ok(())
}

#[test]
fn wrong_digest_stale_ticket_and_missing_seal_never_acknowledge() -> Result<()> {
    let host = tempfile::tempdir()?;
    let c = begin(host.path(),"p","w")?;
    let sha = format!("{:x}",Sha256::digest(b"abc"));
    let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"b".repeat(40),
        "files":[{"name":"changes.patch","size":3,"sha256":sha}]}))?;
    let header = format!("{MARK} {} manifest {} {MARK}",c.ticket,STANDARD.encode(&raw));
    let end = format!("{MARK} {} end {:x} {MARK}",c.ticket,Sha256::digest(&raw));
    let frame = format!("COUNCIL_FILE_V1 changes.patch 3 {sha} 0 YWJj COUNCIL_FILE_V1");
    let complete = format!("{header}\n{frame}\n{end}");
    assert!(c.event(&event(&complete.replace("YWJj","YWJk"))).is_err());
    assert!(c.event(&event(&format!("{header}\n{frame}")))?.is_none());
    assert!(c.event(&event(&complete.replace(&c.ticket,"stale"))).is_err());
    assert!(!c.acknowledged()?);
    assert!(c.event(&event(&complete))?.is_some());
    let next = begin(host.path(),"p","w")?;
    assert!(next.event(&event(&complete)).is_err());
    assert!(!next.acknowledged()?);
    assert!(!can_close(host.path(),"p","w",true)?);
    Ok(())
}
