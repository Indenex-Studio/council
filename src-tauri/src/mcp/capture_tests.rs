use super::*;
use serde_json::json;
use std::process::Command;

fn event(output: &str) -> String {
    json!({"type":"item.completed","item":{"type":"command_execution","status":"completed",
        "exit_code":0,"aggregated_output":output}}).to_string()
}

fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("git").current_dir(repo)
        .env_clear().env("PATH",std::env::var_os("PATH").unwrap())
        .env("GIT_CONFIG_NOSYSTEM","1").env("GIT_CONFIG_GLOBAL","/dev/null")
        .env("GIT_ALLOW_PROTOCOL","file")
        .args(["-c","user.name=Indenex","-c","user.email=15364122+Indenex@users.noreply.github.com",
               "-c","commit.gpgsign=false","-c","core.hooksPath=/dev/null"])
        .args(args).output().unwrap();
    assert!(out.status.success(), "{}",String::from_utf8_lossy(&out.stderr));
    out.stdout
}

#[test]
fn historical_blobless_tree_requires_exact_source() -> Result<()> {
    let host = tempfile::tempdir()?;
    let source = host.path().join("source");
    let launcher = host.path().join("launcher");
    std::fs::create_dir(&source)?;
    git(&source,&["init","-q","-b","main"]);
    // The serving upload-pack reads the source's config, not the clone client's.
    git(&source,&["config","--local","uploadpack.allowFilter","true"]);
    std::fs::write(source.join("model"),b"only present on historical main")?;
    git(&source,&["add","model"]);
    git(&source,&["commit","-qm","original"]);
    let pin = review::revision(&source)?;
    std::fs::write(source.join("model"),b"new tip")?;
    git(&source,&["commit","-qam","advanced"]);
    let url = format!("file://{}",source.display());
    git(host.path(),&["clone","--no-checkout",
        "--filter=blob:none","--depth=2",&url,launcher.to_str().unwrap()]);
    review::check_origin(&launcher,&url)?;
    assert!(review::check_origin(&launcher,"file:///unrelated").is_err());
    assert_ne!(review::revision(&launcher)?,pin);
    assert!(!review::complete_tree(&launcher,&pin)?);
    let fetch = |oid: &str| {
        let args = crate::projects::cloud::historical_fetch("credential.helper=",&url,oid);
        git(&launcher,&args.iter().map(String::as_str).collect::<Vec<_>>());
    };
    fetch(&review::revision(&launcher)?);
    assert!(!review::complete_tree(&launcher,&pin)?);
    fetch(&pin);
    assert!(review::complete_tree(&launcher,&pin)?);
    assert_ne!(review::revision(&launcher)?,pin);
    Ok(())
}

#[test]
fn launcher_with_unrelated_objects_cannot_complete_a_bundle() -> Result<()> {
    use std::process::Stdio;
    let host = tempfile::tempdir()?;
    let repo = review::launcher(host.path(),"p","w");
    std::fs::create_dir_all(&repo)?;
    git(&repo,&["init","-q","-b","main"]);
    std::fs::write(repo.join("base"),b"prerequisite")?;
    git(&repo,&["add","base"]);
    git(&repo,&["commit","-qm","base"]);
    let base = String::from_utf8(git(&repo,&["rev-parse","HEAD"]))?;
    let base = base.trim();
    git(&repo,&["switch","-qc","later"]);
    std::fs::write(repo.join("extra"),b"only in the later tree")?;
    git(&repo,&["add","extra"]);
    git(&repo,&["commit","-qm","later"]);
    let head = String::from_utf8(git(&repo,&["rev-parse","HEAD"]))?;
    let head = head.trim();
    let patch = git(&repo,&["diff","--binary","--full-index",base,head]);
    let complete = git(&repo,&["bundle","create","--version=2","-","main..HEAD"]);
    let g = Grant { owner:Owner::Worker,project_id:"p".into(),thread_id:"w".into() };
    review::verify(host.path(),&g,base,head,&patch,&complete)?;

    // Without --revs, pack-objects writes just the named commit. Its tree
    // and blob are present in the launcher but absent from the prerequisite.
    let mut child = Command::new("git").current_dir(&repo)
        .args(["pack-objects","--stdout"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
    std::io::Write::write_all(&mut child.stdin.take().unwrap(),format!("{head}\n").as_bytes())?;
    let one = child.wait_with_output()?;
    assert!(one.status.success());
    assert_eq!(&one.stdout[8..12],&1u32.to_be_bytes());
    let mut incomplete = complete[..complete.windows(2).position(|w| w==b"\n\n").unwrap()+2].to_vec();
    incomplete.extend(one.stdout);
    assert!(review::verify(host.path(),&g,base,head,&patch,&incomplete).is_err());
    Ok(())
}

#[tokio::test]
async fn unpublished_patch_survives_restart_and_workspace_loss() -> Result<()> {
    use crate::{mcp::{tools::call,transfer},paths::Paths,state::AppState,store::{ProjectInput,Store}};
    let host = tempfile::tempdir()?;
    let paths = Paths::under(host.path());
    paths.ensure()?;
    let st = std::sync::Arc::new(AppState::new(paths,Store::in_memory()?,Default::default()));
    let p = st.store.create_project(&ProjectInput { name:"Review".into(),short:"rv".into(),instructions:String::new(),
        repo_path:None,base_branch:None,github_repo:Some("example/fixture".into()),coordinator_backend:None,coordinator_account_id:None,
        default_worker_accounts:vec![],worker_tools:Default::default(),coordinator_prompt:String::new(),
        coordinator_rules:String::new(),reviewer_account_id:None,both_reply:false,board:None })?;
    let producer = st.store.create_thread(&p.id,"Producer","Work","codex","a",None,"edit_in_worktree","user")?;
    st.store.set_thread_cloud(&producer.id,None,"unpublished","main")?;
    let reviewer = st.store.create_thread(&p.id,"Reviewer","Review","codex","b",None,"read_only","user")?;
    let admin = Grant { owner:Owner::Coordinator,project_id:p.id.clone(),thread_id:"coordinator".into() };
    let reader = Grant { owner:Owner::Worker,project_id:p.id.clone(),thread_id:reviewer.id.clone() };
    let data = &st.paths.data;
    let legacy = st.store.create_thread(&p.id,"Legacy","Expired","codex","a",None,"edit_in_worktree","user")?;
    st.store.set_thread_cloud(&legacy.id,None,"legacy","main")?;
    st.store.set_thread_session(&legacy.id,Some("old-session"))?;
    let recovery = owner_recovery(data,&st.store.thread(&legacy.id)?)?;
    assert!(recovery.is_legacy());
    let pending_now = begin(data,&p.id,&legacy.id)?;
    assert!(recovery.abandon("Expired").is_err());
    assert!(!pending_now.acknowledged()? && !can_close(data,&p.id,&legacy.id,true)?);
    let cloud = tempfile::tempdir()?;
    let repo = cloud.path();
    git(repo,&["init","-q","-b","main"]);
    git(repo,&["commit","--allow-empty","-qm","base"]);
    let launcher = review::launcher(data,&p.id,&producer.id);
    std::fs::create_dir_all(launcher.parent().unwrap())?;
    git(repo,&["clone","--no-local","--depth=1",".",launcher.to_str().unwrap()]);
    let original = review::revision(&launcher)?;
    st.store.set_thread_session(&producer.id,Some("old-producer"))?;
    let producer = st.store.thread(&producer.id)?;
    // Another launch advances main before the first buffered events are flushed.
    // Even one plausible old pin cannot prove the first task's revision.
    let other = st.store.create_thread(&p.id,"Concurrent","Work","codex","a",None,"edit_in_worktree","user")?;
    st.store.set_thread_cloud(&other.id,None,"concurrent","main")?;
    let other = st.store.thread(&other.id)?;
    let second = review::launcher(data,&p.id,&other.id);
    assert_ne!(second,launcher);
    std::thread::scope(|scope| -> Result<()> {
        let advance = scope.spawn(|| -> Result<()> {
            git(repo,&["clone","--no-local","--depth=1",".",second.to_str().unwrap()]);
            git(&second,&["commit","--allow-empty","-qm","advanced main"]);
            review::record_pin(data,&other,"example/fixture",&review::revision(&second)?,false)
        });
        assert!(review::expected(data,&producer,"example/fixture").is_err());
        advance.join().unwrap()
    })?;
    st.store.add_events("thread",&producer.id,&["{}".to_string()])?;
    let advanced = review::revision(&second)?;
    assert_ne!(advanced,original);
    assert_eq!(review::revision(&launcher)?,original);
    private::open(data)?.execute("INSERT INTO cloud_bases VALUES(?,?,?)",params![p.id,producer.id,advanced])?;
    assert!(review::expected(data,&producer,"example/fixture").is_err());
    assert!(review::record_pin(data,&producer,"example/fixture",&advanced,false).is_err());
    assert!(owner_recovery(data,&producer)?.is_legacy());
    review::record_pin(data,&producer,"example/fixture",&original,true)?;
    assert!(review::record_pin(data,&producer,"example/fixture",&advanced,true).is_err());
    assert!(review::expected(data,&producer,"other/repo").is_err());
    assert_eq!(review::expected(data,&other,"example/fixture")?,Some(advanced));
    review::bind_session(data,&other,"first-session")?;
    assert!(review::bind_session(data,&other,"different-session").is_err());
    assert!(review::expected(data,&other,"example/fixture").is_err());
    assert!(!crate::remote::REMOTE_COMMANDS.contains(&"recover_cloud_base"));
    let source = Grant { owner:Owner::Worker,project_id:p.id.clone(),thread_id:producer.id.clone() };
    assert_eq!(review::base(&private::open(data)?,&source)?.as_deref(),Some(original.trim()));
    git(repo,&["switch","-qc","unpublished"]);
    let bytes: Vec<u8> = (0..384u32).flat_map(|i| Sha256::digest(i.to_le_bytes()).to_vec()).collect();
    std::fs::write(repo.join("binary.dat"),&bytes)?;
    git(repo,&["add","binary.dat"]);
    git(repo,&["commit","-qm","binary"]);
    let expected = git(repo,&["diff","--binary","--full-index","main","HEAD","--"]);
    assert!(expected.len() > 3072);
    std::fs::create_dir(repo.join(".council-tmp"))?;
    std::fs::write(repo.join(".council-tmp/results.log"),b"benchmark\n")?;
    let c = begin(data,&p.id,&producer.id)?;
    let ticket = c.ticket.clone();
    let send = |start: &str,count: &str| {
        let output = Command::new("python3").current_dir(repo)
            .args(["-B","-c",SENDER,&ticket,"main",start,count,"results.log"]).output().unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    let first = send("0","1");
    assert!(c.event(&event(&first))?.is_none());
    assert!(!can_close(data,&p.id,&producer.id,true)?);
    assert!(!can_close(host.path(),"other","worker",true)?);
    drop(c);
    let resumed = pending(data,&p.id,&producer.id)?.unwrap();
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
    assert!(pending(data,&p.id,&producer.id)?.is_none());
    assert!(can_close(data,&p.id,&producer.id,true)?);
    let args = json!({"id":producer.id});
    let receipt: Value = serde_json::from_str(&call(&st,&admin,"worker_review_receipt",&args).await?)?;
    assert!(call(&st,&reader,"worker_review_receipt",&args).await.is_err());
    assert!(call(&st,&admin,"share_worker_artifact",&json!({"id":receipt["patch"],"worker":producer.id,"allow":true})).await.is_err());
    for key in ["patch","bundle"] {
        call(&st,&admin,"share_worker_artifact",&json!({"id":receipt[key],"worker":reviewer.id,"allow":true})).await?;
    }
    let visible: Value = serde_json::from_str(&call(&st,&reader,"list_worker_artifacts",&json!({})).await?)?;
    assert_eq!(visible.as_array().unwrap().len(),2);
    assert_eq!(serde_json::from_str::<Value>(&call(&st,&reader,"worker_review_receipt",&args).await?)?,receipt);
    let device = tempfile::tempdir()?;
    let download = |key: &str| -> Result<Vec<u8>> {
        let file = transfer::download(device.path(),receipt[key].as_str().unwrap(),|v| transfer::receive(data,&reader,v))?;
        Ok(std::fs::read(file["path"].as_str().unwrap())?)
    };
    let recovered = download("patch")?;
    assert_eq!(recovered,expected);
    let mut bundle = download("bundle")?;
    let base = receipt["base"].as_str().unwrap();
    let head = receipt["head"].as_str().unwrap();
    review::verify(data,&source,base,head,&expected,&bundle)?;
    assert!(review::verify(data,&source,base,head,b"wrong",&bundle).is_err());
    assert!(review::verify(data,&source,&"1".repeat(40),head,&expected,&bundle).is_err());
    assert!(review::verify(data,&source,base,&"2".repeat(40),&expected,&bundle).is_err());
    *bundle.last_mut().unwrap() ^= 1;
    assert!(review::verify(data,&source,base,head,&expected,&bundle).is_err());
    let verdict = json!({"id":producer.id,"ticket":ticket,"reviewed_base":base,"reviewed_commit":head,
        "passed":true,"summary":"Reviewed the binary change."});
    for key in ["ticket","reviewed_base","reviewed_commit"] {
        let mut bad = verdict.clone();
        bad[key] = json!("wrong");
        assert!(call(&st,&reader,"record_review",&bad).await.is_err());
    }
    call(&st,&reader,"record_review",&verdict).await?;
    assert!(st.store.items(&producer.id,None)?.iter().any(|i| i.kind=="review" && i.data.as_ref().unwrap()["receipt"]==receipt));
    let recorded = st.store.items(&producer.id,None)?.into_iter().rev()
        .find(|i|i.kind=="review").unwrap().data.unwrap();
    review::publication(&st,&producer,&recorded,head)?;
    assert!(review::publication(&st,&producer,&recorded,&"f".repeat(40)).is_err());
    let retarget = |repo: &str| st.store.conn().execute("UPDATE projects SET github_repo=? WHERE id=?",params![repo,p.id]);
    retarget("fork/fixture")?;
    assert!(call(&st,&reader,"worker_review_receipt",&args).await.is_err());
    assert!(call(&st,&reader,"record_review",&verdict).await.is_err());
    assert!(review::publication(&st,&producer,&recorded,head).is_err());
    assert!(crate::projects::review_gate(&st,&producer).await.is_err());
    retarget("example/fixture")?;
    for (branch,base,session) in [("different","main","old-producer"),
        ("unpublished","different","old-producer"),("unpublished","main","other-session")] {
        st.store.set_thread_cloud(&producer.id,None,branch,base)?;
        st.store.set_thread_session(&producer.id,Some(session))?;
        let changed = st.store.thread(&producer.id)?;
        assert!(review::publication(&st,&changed,&recorded,head).is_err());
        assert!(call(&st,&reader,"record_review",&verdict).await.is_err());
    }
    st.store.set_thread_cloud(&producer.id,None,"unpublished","main")?;
    st.store.set_thread_session(&producer.id,Some("old-producer"))?;
    review::publication(&st,&producer,&recorded,head)?;
    // Both entry points must stop before any GitHub lookup. Simulate a new
    // passing review at the identical SHA while the native dialog is open.
    {
        let mut settings = st.settings.write().unwrap();
        settings.github_enabled = true;
        settings.github_confirm_writes = false;
    }
    let passed = st.store.items(&producer.id,None)?.into_iter().rev().find(|i|i.kind=="review").unwrap();
    let weak = std::sync::Arc::downgrade(&st);
    let prompts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = prompts.clone();
    let prior = passed.clone();
    assert!(st.confirm_cloud_draft.set(std::sync::Arc::new(move |prompt| {
        let mut seen = log.lock().unwrap();
        seen.push(prompt);
        if seen.len()==1 { return false; }
        let host = weak.upgrade().unwrap();
        host.store.add_item(&prior.thread_id,"review",&prior.label,&prior.text,
            prior.data.as_ref(),Some("passed"),None).unwrap();
        true
    })).is_ok());
    let denied = call(&st,&admin,"open_pr",&args).await.unwrap_err();
    assert!(denied.to_string().contains("Owner declined"));
    let stale = crate::projects::open_pr(&st,&st.sink(),&producer.id,"Title",false).await.unwrap_err();
    assert!(stale.to_string().contains("approval changed"));
    {
        let seen = prompts.lock().unwrap();
        assert_eq!(seen.len(),2);
        for prompt in seen.iter() {
            for value in ["example/fixture","unpublished","main",head,passed.id.as_str()] {
                assert!(prompt.contains(value));
            }
        }
    }
    assert!(st.store.thread(&producer.id)?.pr_url.is_none());
    call(&st,&admin,"share_worker_artifact",&json!({"id":receipt["bundle"],"worker":reviewer.id,"allow":false})).await?;
    assert!(download("bundle").is_err());
    assert!(call(&st,&reader,"record_review",&verdict).await.is_err());
    begin(data,&p.id,&producer.id)?;
    assert!(call(&st,&admin,"worker_review_receipt",&args).await.is_err());
    let local = tempfile::tempdir()?;
    git(local.path(),&["init","-q"]);
    let path = host.path().join("review.patch");
    std::fs::write(&path,&recovered)?;
    git(local.path(),&["apply",path.to_str().unwrap()]);
    assert_eq!(std::fs::read(local.path().join("binary.dat"))?,bytes);
    Ok(())
}

#[test]
fn capture_success_never_replaces_the_work_outcome() -> Result<()> {
    let root = tempfile::tempdir()?;
    let data = root.path();
    for (worker,outcome) in [("failed",Some("build failed")),("done",None),("lost",None)] {
        let c = begin(data,"p",worker)?;
        if worker != "lost" { c.record_task(outcome)?; }
        drop(c);
        let retry = pending(data,"p",worker)?.unwrap();
        if worker == "failed" { retry.record_task(None)?; } // immutable
        let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"a".repeat(40),
            "files":[{"name":"changes.patch","size":0,"sha256":format!("{:x}",Sha256::digest(b""))}]}))?;
        let seal = event(&format!("{MARK} {} manifest {} {MARK}\n{MARK} {} end {:x} {MARK}",
            retry.ticket,STANDARD.encode(&raw),retry.ticket,Sha256::digest(&raw)));
        assert!(retry.event(&seal)?.is_some());
        assert!(retry.acknowledged()?);
        assert_eq!(successful(data,"p",worker)?,worker=="done");
        let error = last_failure(data,"p",worker)?;
        assert_eq!(error,retry.task_error()?);
        assert_eq!(error.as_deref(),if worker=="lost" { Some(UNKNOWN) } else { outcome });
    }
    Ok(())
}

#[test]
fn repeated_failed_seals_are_bounded_across_restarts() -> Result<()> {
    let root = tempfile::tempdir()?;
    let c = begin(root.path(),"p","w")?;
    let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"b".repeat(40),
        "files":[{"name":"changes.patch","size":3,"sha256":format!("{:x}",Sha256::digest(b"abc"))},
                 {"name":"review.bundle","size":3,"sha256":format!("{:x}",Sha256::digest(b"abc"))}]}))?;
    let m = parse(&raw)?;
    let mut db = private::open(root.path())?;
    db.execute("INSERT INTO worker_launches VALUES('p','w','org/repo','main',?,'launch','s',1,'b')",[&m.base])?;
    db.execute("UPDATE captures SET manifest=?",[&raw])?;
    for _ in 0..10 {
        assert!(c.acknowledge(&mut db,&raw,&m,|_,_|unreachable!()).is_err());
    }
    for f in &m.files { private::put(&mut db,&c.source,f,0,"YWJj")?; }
    drop(db);
    let mut runs = 0;
    private::VERIFIED_BYTES.with(|n| n.set(0));
    for _ in 0..32 {
        let resumed = pending(root.path(),"p","w")?.unwrap();
        let mut reopened = private::open(root.path())?;
        assert!(resumed.acknowledge(&mut reopened,&raw,&m,|_,_| {
            runs += 1;
            anyhow::bail!("invalid Git pack")
        }).is_err());
    }
    assert_eq!(runs,MAX_SEALS);
    assert_eq!(private::VERIFIED_BYTES.with(|n| n.get()),6*MAX_SEALS as usize);
    let seal = event(&format!("{MARK} {} manifest {} {MARK}\n{MARK} {} end {:x} {MARK}",
        c.ticket,STANDARD.encode(&raw),c.ticket,Sha256::digest(&raw)));
    assert!(c.event(&seal).is_err());
    assert_eq!(private::VERIFIED_BYTES.with(|n| n.get()),6*MAX_SEALS as usize);
    assert!(c.prompt("main").is_err());
    assert!(!c.acknowledged()? && !can_close(root.path(),"p","w",true)?);
    assert!(begin(root.path(),"p","other")?.prompt("main").is_ok());
    Ok(())
}

#[test]
fn replay_of_four_mib_checks_one_block_per_chunk_and_one_full_seal() -> Result<()> {
    let host = tempfile::tempdir()?;
    let c = begin(host.path(),"p","w")?;
    let mut db = private::open(host.path())?;
    let bytes = vec![93u8;4*1024*1024];
    let sha = format!("{:x}",Sha256::digest(&bytes));
    let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"b".repeat(40),
        "files":[{"name":"changes.patch","size":bytes.len(),"sha256":sha}]}))?;
    let m = parse(&raw)?;
    let id = c.id(&m.files[0])?;
    let tx = db.transaction()?;
    tx.execute("INSERT INTO files VALUES(?,'p','w','changes.patch',?,?,?,1,0)",
        params![id,bytes.len() as u64,sha,bytes.len() as u64])?;
    for (i,b) in bytes.chunks(3072).enumerate() {
        tx.execute("INSERT INTO blocks VALUES(?,?,?,?)",
            params![id,(i*3072) as u64,b,format!("{:x}",Sha256::digest(b))])?;
    }
    tx.commit()?;
    private::VERIFIED_BYTES.with(|n| n.set(0));
    let marker = cloud_files::MARKER;
    for (i,b) in bytes.chunks(3072).enumerate() {
        let frame = format!("{marker} changes.patch {} {sha} {} {} {marker}",
            bytes.len(),i*3072,STANDARD.encode(b));
        cloud_files::ingest(&mut db,&c.source,&m.files,&frame)?;
    }
    assert_eq!(private::VERIFIED_BYTES.with(|n| n.get()),bytes.len());
    assert!(!c.acknowledged()?);
    let seal = event(&format!("{MARK} {} manifest {} {MARK}\n{MARK} {} end {:x} {MARK}",
        c.ticket,STANDARD.encode(&raw),c.ticket,Sha256::digest(&raw)));
    db.execute("UPDATE blocks SET bytes=zeroblob(length(bytes)) WHERE pos=0",[])?;
    assert!(c.event(&seal).is_err());
    assert!(!c.acknowledged()?);
    db.execute("UPDATE blocks SET bytes=? WHERE pos=0",params![&bytes[..3072]])?;
    private::VERIFIED_BYTES.with(|n| n.set(0));
    assert!(c.event(&seal)?.is_some());
    assert_eq!(private::VERIFIED_BYTES.with(|n| n.get()),bytes.len());
    Ok(())
}

#[test]
fn receipt_and_download_reject_damaged_digest_and_missing_empty_block() -> Result<()> {
    let root = tempfile::tempdir()?;
    let c = begin(root.path(),"p","w")?;
    let mut db = private::open(root.path())?;
    let reader = Grant { owner:Owner::Coordinator,project_id:"p".into(),thread_id:"admin".into() };
    let mut store = |name: &str, bytes: &[u8]| -> Result<String> {
        let f = private::FileInfo { name:name.into(),size:bytes.len() as u64,
            sha256:format!("{:x}",Sha256::digest(bytes)) };
        private::put(&mut db,&c.source,&f,0,&STANDARD.encode(bytes))?;
        c.id(&f)
    };
    let patch = store("changes.patch",b"")?;
    let bundle = store("review.bundle",b"fixture")?;
    db.execute("INSERT INTO worker_launches VALUES('p','w','org/repo','main','base','launch','session',1,'work')",[])?;
    let sealed = review::seal_id(&review::identity(&db,&c.source)?.unwrap(),&c.ticket,"base","head",&patch,&bundle)?;
    db.execute("INSERT INTO sealed_launches VALUES(?,?)",params![c.ticket,sealed])?;
    db.execute("UPDATE captures SET acknowledged=1",[])?;
    db.execute("INSERT INTO launch_reviews VALUES(?,'base','head',?,?,1)",params![c.ticket,patch,bundle])?;
    review::receipt(&db,&reader,"w")?;
    for sql in ["UPDATE launch_reviews SET head='replacement'", "UPDATE worker_launches SET repo='fork/repo'"] {
        let tx = db.transaction()?;
        tx.execute(sql,[])?;
        assert!(review::receipt(&tx,&reader,"w").is_err());
        tx.rollback()?;
    }
    assert_eq!(private::get(&db,&reader,&patch,0)?["data"],"");
    for (sql,id) in [("UPDATE blocks SET digest='bad' WHERE file=?",&bundle),
                     ("UPDATE blocks SET pos=1 WHERE file=?",&patch)] {
        let tx = db.transaction()?;
        assert_eq!(tx.execute(sql,[id])?,1);
        assert!(review::receipt(&tx,&reader,"w").is_err());
        assert!(private::get(&tx,&reader,id,0).is_err());
        tx.rollback()?;
    }
    // Preserve the fixture bytes but detach the only block from its file.
    db.execute("UPDATE blocks SET file='detached' WHERE file=?",[&patch])?;
    assert!(review::receipt(&db,&reader,"w").is_err());
    assert!(private::get(&db,&reader,&patch,0).is_err());
    Ok(())
}

#[test]
fn verification_allows_other_writers_and_rejects_stale_seals() -> Result<()> {
    for change in [
        "INSERT INTO readers VALUES('unrelated','reader')",
        "UPDATE captures SET acknowledged=-1",
        "UPDATE captures SET manifest=x'00'",
        "UPDATE worker_launches SET oid='changed'",
        "UPDATE worker_launches SET session='changed'",
        "UPDATE files SET author='other'",
        "UPDATE blocks SET bytes=x'000000'",
    ] {
        let host = tempfile::tempdir()?;
        let c = begin(host.path(),"p","w")?;
        let mut db = private::open(host.path())?;
        let mut other = private::open(host.path())?;
        other.busy_timeout(std::time::Duration::ZERO)?;
        let sha = format!("{:x}",Sha256::digest(b"abc"));
        let raw = serde_json::to_vec(&json!({"base":"a".repeat(40),"head":"b".repeat(40),
            "files":[{"name":"changes.patch","size":3,"sha256":sha},
                     {"name":"review.bundle","size":3,"sha256":sha}]}))?;
        let m = parse(&raw)?;
        db.execute("INSERT INTO worker_launches VALUES('p','w','org/repo','main',?,'launch','session',1,'work')",[&m.base])?;
        db.execute("UPDATE captures SET manifest=?",[&raw])?;
        for f in &m.files { private::put(&mut db,&c.source,f,0,"YWJj")?; }
        let mut committed = false;
        let outcome = c.acknowledge(&mut db,&raw,&m,|patch,bundle| {
            assert_eq!((patch,bundle),(&b"abc"[..],&b"abc"[..]));
            let tx = other.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            assert!(tx.execute(change,[])? > 0);
            tx.commit()?;
            committed = true;
            Ok(())
        });
        assert!(committed,"writer blocked during verification");
        let allowed = change.starts_with("INSERT");
        assert_eq!(outcome.is_ok(),allowed,"{change}");
        assert_eq!(c.acknowledged()?,allowed);
        let receipt: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM launch_reviews)",[],|r|r.get(0))?;
        assert_eq!(receipt,allowed);
    }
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

#[test]
fn expiry_never_succeeds_and_owner_abandonment_is_scoped() -> Result<()> {
    let host = tempfile::tempdir()?;
    let root = host.path();
    let c = begin(root,"p","w")?;
    let other = begin(root,"q","w")?;
    let mut db = private::open(root)?;
    let data: Vec<u8> = (0..134232).map(|n| n as u8).collect();
    let snapshot = || -> Result<Capture> {
        let mut proposal = c.clone();
        proposal.confirmation_revision = Some(revision(&private::open(root)?,"p","w")?);
        Ok(proposal)
    };
    let info = private::FileInfo { name:"model.bin".into(),size:data.len() as u64,
        sha256:format!("{:x}",Sha256::digest(&data)) };
    let part = STANDARD.encode(&data[..3072]);
    private::put(&mut db,&c.source,&info,0,&part)?;
    private::put(&mut db,&other.source,&info,0,&part)?;
    let before_resume = snapshot()?;
    recovery_started(root,"p","w")?;
    assert!(before_resume.abandon("Stopped again").is_err());
    let before_upload = snapshot()?;
    private::put(&mut db,&c.source,&info,3072,&STANDARD.encode(&data[3072..6144]))?;
    drop(db);
    let mut db = private::open(root)?;
    assert!(before_upload.abandon("Expired").is_err());
    assert!(!abandoned(root,"p","w")?);
    let id = private::identity("p","w",&info)?;
    assert_eq!(db.query_row("SELECT received FROM files WHERE id=?",[&id],|r|r.get::<_,u64>(0))?,6144);
    assert_eq!(db.query_row("SELECT bytes FROM blocks WHERE file=? AND pos=3072",[&id],
        |r|r.get::<_,Vec<u8>>(0))?,data[3072..6144]);
    db.execute("UPDATE files SET updated=0",[])?;
    let keep = private::FileInfo { name:"keep.bin".into(),..info };
    let done = private::put(&mut db,&c.source,&keep,0,&STANDARD.encode(&data))?;
    assert_eq!(db.query_row("SELECT count(*) FROM files WHERE project='p' AND complete=0",[],|r| r.get::<_,i64>(0))?,1);
    assert!(!can_close(root,"p","w",true)?);
    assert!(!c.acknowledged()?);
    let retry = private::FileInfo { name:"retry.bin".into(),..keep };
    private::put(&mut db,&c.source,&retry,0,&part)?;
    let confirmed = snapshot()?;
    recovery_started(root,"q","w")?;
    assert!(confirmed.abandon("").is_err());
    assert_eq!(confirmed.abandon("Workspace expired")?,2);
    assert!(confirmed.abandon("again").is_err());
    assert!(!c.acknowledged()?);
    assert!(abandoned(root,"p","w")? && can_close(root,"p","w",true)?);
    assert!(!can_close(root,"q","w",true)?);
    assert_eq!(db.query_row("SELECT count(*) FROM blocks",[],|r|r.get::<_,i64>(0))?,2);
    assert_eq!(db.query_row("SELECT reason FROM abandoned_captures WHERE ticket=?",[c.ticket()],|r|r.get::<_,String>(0))?,"Workspace expired");
    let recovered = private::get(&db,&c.source,done["id"].as_str().unwrap(),0)?;
    assert_eq!(STANDARD.decode(recovered["data"].as_str().unwrap())?,data);
    assert!(!crate::remote::REMOTE_COMMANDS.contains(&"abandon_cloud_capture"));
    for owner in [Owner::Coordinator,Owner::Reviewer,Owner::Worker] {
        assert!(!crate::mcp::tools::list(owner).iter().any(|v| v["name"]=="abandon_cloud_capture"));
    }
    Ok(())
}
