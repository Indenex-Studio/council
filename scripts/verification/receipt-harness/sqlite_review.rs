// Included inside T216's private tests. Only the mock coordinator owns Stop intent.
#[test]
fn sqlite_stop_redelivery_after_restart() {
    use rusqlite::OpenFlags;
    use std::fs;

    let dir = std::env::current_dir().unwrap().join(format!("review-{}", Uuid::new_v4()));
    fs::create_dir(&dir).unwrap();
    let open = |name: &str, initial: bool| {
        let path = dir.join(name);
        if initial {
            fs::File::create_new(&path).unwrap();
        }
        let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).unwrap();
        db.pragma_update(None, "synchronous", "FULL").unwrap();
        db
    };
    // Independent synthetic checkpoint over every terminal marker and epoch.
    // The coordinator keeps only a digest, never a resumable review event.
    let seal = |db: &Connection| {
        let rows: String = db.query_row(
            "SELECT group_concat(entry, '|') FROM (
                SELECT json_array('nonce',slot,nonce,binding,phase) AS entry
                FROM shadow_review_nonce_v1
                UNION ALL
                SELECT json_array('epoch',slot,subject,generation,binding,stopped)
                FROM shadow_review_epoch_v1 ORDER BY 1
             )", [], |r| r.get(0),
        ).unwrap();
        fingerprint("fixture-review-checkpoint", &[&rows])
    };
    let expected = |db: &Connection| -> String {
        db.query_row("SELECT seal FROM stops", [], |r| r.get(0)).unwrap()
    };
    let live = assignment();
    let mut newer = live.clone();
    newer.reviewer.generation += 1;
    newer.reviewer.session_id.push('x');

    let old = {
        let mut db = open("review.db", true);
        let intent = open("coordinator.db", true);
        db.execute_batch(JOURNAL_V1).unwrap();
        intent.execute_batch(
            "CREATE TABLE stops(slot TEXT PRIMARY KEY, binding TEXT NOT NULL, seal TEXT NOT NULL,
             pending INTEGER NOT NULL CHECK(pending IN (0,1))) STRICT;"
        ).unwrap();
        let mut host = ReviewHost::recover(&mut db, scope(&live)).unwrap();
        let event = offer(&mut host, &live).unwrap();
        host.receive(Some(&live), Event::Authenticated(&event)).unwrap();

        // Commit intent independently, then abort revocation after the epoch update.
        intent.execute("INSERT INTO stops VALUES(?1,?2,?3,1)",
                       params![host.key, live.reviewer.binding(), seal(host.db)]).unwrap();
        host.db.execute_batch(
            "CREATE TEMP TRIGGER fail_revocation BEFORE UPDATE ON shadow_review_nonce_v1
             WHEN NEW.phase='revoked' BEGIN SELECT RAISE(ABORT,'fixture'); END;"
        ).unwrap();
        assert_eq!(host.stop(&live.reviewer), Err(Reject::Storage));
        assert_eq!(host.reserve(&live.worker, &newer.reviewer, deadline()), Err(Reject::Storage));
        assert_eq!(host.with_eligibility(Some(&live), &event.echo, |_| panic!()),
                   Err(Reject::Storage));
        event.echo
    };

    fs::copy(dir.join("review.db"), dir.join("pre-stop.db")).unwrap();

    // Resolve the stopped run from the mock assignment, never from the old echo.
    let pending = |intent: &Connection, host: &ReviewHost<'_>| -> rusqlite::Result<bool> {
        intent.query_row("SELECT pending FROM stops WHERE slot=?1 AND binding=?2",
                         params![host.key, live.reviewer.binding()], |r| r.get(0))
    };
    let admit = |intent: &Connection, host: &mut ReviewHost<'_>, next: &Assignment| {
        if pending(intent, host)? {
            return Err(Reject::Storage);
        }
        offer(host, next)
    };
    {
        let mut db = open("review.db", false);
        let intent = open("coordinator.db", false);
        assert_eq!(seal(&db), expected(&intent));
        assert_eq!(phase(&db, &old), "received");
        let mut host = ReviewHost::recover(&mut db, scope(&live)).unwrap();
        assert_eq!(phase(host.db, &old), "revoked");
        let stopped: bool = host.db.query_row(
            "SELECT stopped FROM shadow_review_epoch_v1 WHERE slot=?1 AND binding=?2",
            params![host.key, live.reviewer.binding()], |r| r.get(0),
        ).unwrap();
        assert!(!stopped);
        assert!(pending(&intent, &host).unwrap());
        assert_eq!(admit(&intent, &mut host, &newer).err(), Some(Reject::Storage));
        host.stop(&live.reviewer).unwrap();
        assert_eq!(intent.execute(
            "UPDATE stops SET pending=0, seal=?3 WHERE slot=?1 AND binding=?2 AND pending=1",
            params![host.key, live.reviewer.binding(), seal(host.db)],
        ).unwrap(), 1);
    }
    {
        let mut db = open("review.db", false);
        let intent = open("coordinator.db", false);
        let committed = expected(&intent);
        assert_ne!(seal(&open("pre-stop.db", false)), committed);
        assert_eq!(seal(&db), committed);
        let mut host = ReviewHost::recover(&mut db, scope(&live)).unwrap();
        assert_eq!(admit(&intent, &mut host, &live).err(), Some(Reject::Revoked));
        let fresh = admit(&intent, &mut host, &newer).unwrap();
        assert_ne!(fresh.echo.nonce, old.nonce);
        assert_eq!(host.with_eligibility(Some(&live), &old, |_| panic!()),
                   Err(Reject::WrongHandoff));
        assert_eq!(host.receive(Some(&newer), Event::Advisory), Err(Reject::FormalReviewRequired));
        assert_eq!(host.with_eligibility(Some(&newer), &fresh.echo, |_| panic!()),
                   Err(Reject::Pending));
        host.receive(Some(&newer), Event::Authenticated(&fresh)).unwrap();
        host.with_eligibility(Some(&newer), &fresh.echo, |p| assert!(p.target == &newer)).unwrap();
        assert_eq!(phase(host.db, &fresh.echo), "consumed");
        assert_eq!(phase(host.db, &old), "revoked");
    }
    fs::remove_dir_all(dir).unwrap();
}
