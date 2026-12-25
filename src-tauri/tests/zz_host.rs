use council_lib::{store::Store, backends::BackendKind};
use std::io::Write;
use std::time::{Duration, Instant};
// arg via env: PROBE_DB, PROBE_MS. Bulk writes make the log index grow past its first 32 KB.
#[test]
fn host() {
    let Some(db) = std::env::var_os("PROBE_DB") else { return };
    let ms: u64 = std::env::var("PROBE_MS").unwrap().parse().unwrap();
    let s = open(std::path::Path::new(&db));
    let (end, mut i) = (Instant::now() + Duration::from_millis(ms), 0u32);
    let base = s.accounts().unwrap().len();
    // One transaction of over 4,096 pages, as a long turn or a migration: the log index outgrows 32 KB.
    let big = |k: u32| { let a = s.add_account(BackendKind::Claude, "big", Some(std::path::Path::new(&format!("/b{k}/{}", "x".repeat(20 << 20))))).unwrap(); s.remove_account(&a.id).unwrap(); };
    let small = std::env::var_os("PROBE_SMALL_ONLY").is_some();
    if !small { big(0); }
    let mut next = Instant::now() + Duration::from_millis(1500);
    println!("\nREADY {base}");
    while Instant::now() < end {
        if std::env::var_os("PROBE_SAVE").is_some() && i % 20 == 0 { if let Err(e) = s.save_missing_log() { println!("SAVE {e:#}"); } }
        if !small && Instant::now() > next { big(i + 1); next = Instant::now() + Duration::from_millis(1500); }
        let name = format!("acct {} {}", base, i);
        match s.add_account(BackendKind::Claude, &name, Some(std::path::Path::new(&format!("/h/{base}/{i}")))) {
            Ok(_) => { i += 1; println!("C {}", base as u32 + i); }
            Err(e) => println!("ERR {e:#}"),
        }
        std::io::stdout().flush().unwrap();
    }
    if std::env::var_os("PROBE_SAVE").is_some() { println!("LAST {:?}", s.save_missing_log()); }
    println!("END");
    unsafe { libc::_exit(0) }
}
fn open(p:&std::path::Path)->Store{Store::open_locked(p,Duration::ZERO).unwrap()}
