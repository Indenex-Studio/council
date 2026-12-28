use super::*;

#[test]
fn a_resume_that_was_cut_off_holds_nothing_back() {
    let store = Store::in_memory().unwrap();
    let p = store.create_project(&crate::store::ProjectInput { name: "P".into(), short: "p".into(), ..Default::default() }).unwrap();
    assert!(get(&store, &p.id).unwrap().is_none());
    store.conn().execute("INSERT INTO project_pauses VALUES(?1,1,'r','{\"stopped\":[]}')", [&p.id]).unwrap();
    remember(&store, &p.id, "t1").unwrap();
    remember(&store, &p.id, "t1").unwrap();
    assert_eq!(get(&store, &p.id).unwrap().unwrap().body["stopped"], json!(["t1"]));
    store.conn().execute("UPDATE project_pauses SET body=json_set(body,'$.resuming',1)", []).unwrap();
    assert!(get(&store, &p.id).unwrap().is_none());
}
