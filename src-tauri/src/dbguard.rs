//! What the user sees when the database is in use or tampered with (the checks are in `store::guard`).

use crate::state::{AppState, Shared};
use crate::store::guard::{InUse, LogState};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, MessageDialogKind};

const EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// Council can't start: say why and what to do, then quit. Nothing on disk is changed.
pub fn cannot_open(e: &anyhow::Error) {
    eprintln!("council: could not open the database: {e:#}");
    let (title, text) = cannot_open_text(e);
    let mut ctx = crate::context();
    ctx.config_mut().app.windows.clear();
    let app = tauri::Builder::default().plugin(tauri_plugin_dialog::init()).build(ctx).expect("error while starting Council");
    let mut shown = false;
    app.run(move |app, event| {
        if matches!(event, tauri::RunEvent::Ready) && !std::mem::replace(&mut shown, true) {
            let quit = app.clone();
            app.dialog().message(&text).title(title).kind(MessageDialogKind::Error).show(move |_| quit.exit(1));
        }
    });
}

fn cannot_open_text(e: &anyhow::Error) -> (&'static str, String) {
    if e.is::<InUse>() {
        (
            "Council's data is in use",
            "Another program has Council's data open, so Council didn't start. Nothing was changed.\n\n\
             1. If Council is already open, use that window.\n\
             2. If you just closed Council, wait a minute. It may still be saving.\n\
             3. Otherwise close any program that is reading Council's data, such as a database viewer or a script.\n\n\
             Then open Council again."
                .into(),
        )
    } else {
        (
            "Council couldn't open its data",
            format!("Council didn't start because it couldn't open its database.\n\n{e:#}\n\nDon't delete council.db or council.db-wal: they hold your data."),
        )
    }
}

/// Look every few seconds whether the database's log is still Council's own. If not, save a copy and
/// tell the user: once, and again only if it gets worse.
pub fn watch(app: AppHandle, st: Shared) {
    std::thread::spawn(move || {
        let mut told = None;
        loop {
            std::thread::sleep(EVERY);
            let Some(text) = check(&st, &mut told) else { continue };
            app.dialog().message(text).title("Council's data needs attention").kind(MessageDialogKind::Warning).show(|_| {});
        }
    });
}

/// One look. Some(text) when there is something new to tell the user.
fn check(st: &AppState, told: &mut Option<LogState>) -> Option<String> {
    let state = st.store.log_state()?;
    if state == LogState::Ours {
        return None;
    }
    // First the quick step that keeps newer changes, then the copy, which can take minutes.
    let kept = st.store.save_missing_log();
    if let Err(e) = &kept {
        eprintln!("council: could not save the deleted database log: {e:#}");
    }
    if *told == Some(LogState::Replaced) || *told == Some(state) {
        return None;
    }
    *told = Some(state);
    let copy = st.store.rescue_to(&st.paths.data.join("rescue"));
    let what = "Another program changed Council's database files while Council was open.";
    let copied = match &copy {
        Ok(p) => format!("Council saved a full, checked copy of your data here:\n{}", p.display()),
        Err(e) => {
            eprintln!("council: could not save a rescue copy: {e:#}");
            format!("Council tried to save a copy of your data, but couldn't: {e:#}.")
        }
    };
    let next = if state == LogState::Missing && kept.is_ok() {
        "Council is still saving your changes. Close the other program, then quit and reopen Council when your work allows."
    } else {
        "Changes made from now on may be lost when Council closes. Close the other program, then quit Council soon. Keep the copy: if anything is missing when you reopen Council, it may only be there."
    };
    Some(format!("{what}\n\n{copied}\n\n{next}"))
}

/// The last changes, if the log was deleted.
pub fn on_exit(st: &AppState) {
    if let Err(e) = st.store.save_missing_log() {
        eprintln!("council: could not save the deleted database log: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{paths::Paths, settings::Settings, store::Store};

    #[test]
    fn in_use_says_what_to_do() {
        let (title, text) = cannot_open_text(&InUse.into());
        assert!(title.contains("in use") && text.contains("already open") && text.contains("open Council again"));
        let (_, text) = cannot_open_text(&anyhow::anyhow!("disk I/O error"));
        assert!(text.contains("disk I/O error") && text.contains("Don't delete"));
    }

    #[test]
    fn a_deleted_log_is_reported_once_and_again_only_when_replaced() {
        let t = tempfile::tempdir().unwrap();
        let paths = Paths::under(t.path());
        paths.ensure().unwrap();
        let store = Store::open_locked(&paths.db(), std::time::Duration::ZERO).unwrap();
        let log = paths.data.join("council.db-wal");
        let st = AppState::new(paths, store, Settings::default());
        let mut told = None;
        assert_eq!(check(&st, &mut told), None);
        std::fs::remove_file(&log).unwrap();
        for (replaced, copies) in [(false, 1), (true, 2)] {
            if replaced {
                std::fs::write(&log, b"").unwrap();
            }
            let text = check(&st, &mut told).unwrap();
            assert!(text.contains("full, checked copy"), "{text}");
            assert_eq!(text.contains("may be lost"), replaced, "{text}");
            assert_eq!(check(&st, &mut told), None);
            assert_eq!(std::fs::read_dir(st.paths.data.join("rescue")).unwrap().count(), copies);
        }
    }
}
