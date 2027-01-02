//! Everything here happens in temporary folders, with stand-in scripts. No container is touched.

use super::*;
use std::os::unix::fs::{chown, symlink};

const FAKE: Scripts = Scripts { launcher: b"#!/usr/bin/env python3\n# stand-in launcher\n", dialog: b"#!/usr/bin/env python3\n# stand-in dialog\n" };
const NEWER: Scripts = Scripts { launcher: b"#!/usr/bin/env python3\n# newer launcher\n", dialog: b"#!/usr/bin/env python3\n# newer dialog\n" };

struct Home {
    at: Places,
    _dir: tempfile::TempDir,
}

/// An installed Council in a home folder with this name, on a host that has Python.
fn home(name: &str) -> Home {
    let dir = tempfile::tempdir().unwrap();
    let share = dir.path().join(name).join(".local/share");
    let app = share.join("council/app/council");
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::create_dir_all(share.join("applications")).unwrap();
    fs::write(&app, "app").unwrap();
    let host = dir.path().join("host");
    fs::create_dir_all(host.join("usr/bin")).unwrap();
    fs::write(host.join("usr/bin/python3.14"), "python").unwrap();
    fs::set_permissions(host.join("usr/bin/python3.14"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("python3.14", host.join(PYTHON)).unwrap();
    Home { at: Places { apps: vec![app], entry: share.join("applications/council.desktop"), host }, _dir: dir }
}

impl Home {
    fn app(&self) -> &Path {
        &self.at.apps[0]
    }
    fn entry(&self) -> String {
        fs::read_to_string(&self.at.entry).unwrap()
    }
    fn set(&self, entry: &str) {
        fs::write(&self.at.entry, entry).unwrap();
    }
    fn script(&self, name: &str) -> PathBuf {
        self.app().with_file_name(name)
    }
    /// What an update does the first time the new version opens.
    fn refresh(&self) -> Done {
        refresh_at(&self.at, Some(FAKE)).unwrap()
    }
    fn leftovers(&self) -> usize {
        [self.app(), &self.at.entry].iter().flat_map(|p| fs::read_dir(p.parent().unwrap()).unwrap())
            .filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count()
    }
}

/// The text that scripts/install.sh wrote in every version from v0.1.3 to v0.1.69.
fn v0_1_69(bx: &str, app: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\n\
         Exec=distrobox enter {bx} -- {}\nIcon=council\nTerminal=false\nCategories=Utility;Development;\nStartupWMClass=council\n",
        app.display()
    )
}

/// The text that scripts/install.sh wrote up to v0.1.2.
fn appimage(h: &Home) -> String {
    page(&format!("{}/Applications/Council.AppImage", h.app().ancestors().nth(5).unwrap().display()), "")
}

#[test]
fn an_update_moves_the_old_entry_to_the_launcher() {
    let h = home("user");
    h.set(&v0_1_69("claude", h.app()));
    assert_eq!(h.refresh(), Done::Written);
    let (app, dir) = (h.app().display(), h.app().parent().unwrap().display());
    assert_eq!(
        h.entry(),
        format!(
            "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\n\
             Exec=/usr/bin/python3 {dir}/council-launcher.py --box claude --app {app}\nIcon=council\nTerminal=false\n\
             Categories=Utility;Development;\nStartupWMClass=council\nActions=direct;\n\n\
             [Desktop Action direct]\nName=Open without startup checks\nExec=distrobox enter claude -- {app}\n"
        )
    );
    assert_eq!(fs::read(h.script(LAUNCHER)).unwrap(), FAKE.launcher);
    assert_eq!(fs::read(h.script(DIALOG)).unwrap(), FAKE.dialog);
    for f in [LAUNCHER, DIALOG] {
        assert_eq!(fs::metadata(h.script(f)).unwrap().mode() & 0o777, 0o755);
    }
    assert_eq!(fs::read(h.app()).unwrap(), b"app");
    assert_eq!(h.leftovers(), 0);

    // The next start changes nothing, not even the file's identity.
    let before = fs::metadata(&h.at.entry).unwrap().ino();
    assert_eq!(h.refresh(), Done::Unchanged);
    assert_eq!(fs::metadata(&h.at.entry).unwrap().ino(), before);

    // An older install.sh writes its entry again: the next start of this version moves it again.
    h.set(&v0_1_69("claude", h.app()));
    assert_eq!(h.refresh(), Done::Written);
    // A later version brings its own scripts.
    assert_eq!(refresh_at(&h.at, Some(NEWER)).unwrap(), Done::Unchanged);
    assert_eq!(fs::read(h.script(LAUNCHER)).unwrap(), NEWER.launcher);
    assert_eq!(fs::read(h.script(DIALOG)).unwrap(), NEWER.dialog);
}

#[test]
fn without_the_scripts_an_update_changes_nothing() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    h.set(&old);
    assert_eq!(refresh_at(&h.at, None).unwrap(), Done::Unchanged);
    assert_eq!(h.entry(), old);
    assert!(!h.script(LAUNCHER).exists());
    // And a new install gets the entry that v0.1.69 wrote.
    fs::remove_file(&h.at.entry).unwrap();
    assert_eq!(install_at(&h.at, None, "claude").unwrap(), Done::Written);
    assert_eq!(h.entry(), old);
}

#[test]
fn an_update_leaves_every_other_entry_alone() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    let others = [
        old.replace("Name=Council", "Name=My Council"),
        old.replace("Exec=", "Exec=env GDK_BACKEND=x11 "),
        format!("{old}Keywords=ai;\n"),
        old.trim_end().to_string(),
        old.replace("council/app/council", "other/app/council"),
        v0_1_69("claude; true", h.app()),
        v0_1_69("--root", h.app()),
        "[Desktop Entry]\nType=Application\nName=Firefox\nExec=firefox\n".into(),
        String::new(),
        page(h.app().to_str().unwrap(), ""), // scripts/setup-device.sh
        appimage(&h),
    ];
    for text in others {
        h.set(&text);
        assert_eq!(h.refresh(), Done::Unchanged, "{text}");
        assert_eq!(h.entry(), text);
    }
    assert!(!h.script(LAUNCHER).exists());
    // Removed from the menu: it stays removed.
    fs::remove_file(&h.at.entry).unwrap();
    assert_eq!(h.refresh(), Done::Unchanged);
    assert!(!h.at.entry.exists());
}

#[test]
fn a_linked_or_locked_entry_stays() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    let kept = h.app().with_file_name("dotfiles.desktop");
    fs::write(&kept, &old).unwrap();
    symlink(&kept, &h.at.entry).unwrap();
    assert_eq!(h.refresh(), Done::Unchanged);
    assert!(matches!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Kept(_)));
    assert!(fs::symlink_metadata(&h.at.entry).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(&kept).unwrap(), old);

    fs::remove_file(&h.at.entry).unwrap();
    h.set(&old);
    // A second name for the same file, somewhere else.
    let twin = h.app().with_file_name("twin.desktop");
    fs::hard_link(&h.at.entry, &twin).unwrap();
    assert_eq!(h.refresh(), Done::Unchanged);
    assert!(matches!(install_at(&h.at, Some(FAKE), "other").unwrap(), Done::Kept(_)));
    assert_eq!(fs::metadata(&twin).unwrap().ino(), fs::metadata(&h.at.entry).unwrap().ino());
    fs::remove_file(&twin).unwrap();
    fs::set_permissions(&h.at.entry, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(h.refresh(), Done::Unchanged);
    assert_eq!(h.entry(), old);
}

#[test]
fn a_changed_entry_that_uses_the_launcher_gets_new_scripts() {
    let h = home("user");
    h.set(&v0_1_69("claude", h.app()));
    h.refresh();
    let mine = h.entry() + "X-Mine=1\n";
    h.set(&mine);
    assert_eq!(refresh_at(&h.at, Some(NEWER)).unwrap(), Done::Unchanged);
    assert_eq!(h.entry(), mine);
    assert_eq!(fs::read(h.script(LAUNCHER)).unwrap(), NEWER.launcher);
}

#[test]
fn nothing_moves_without_python_on_the_host() {
    let h = home("user");
    fs::remove_file(h.at.host.join(PYTHON)).unwrap();
    let old = v0_1_69("claude", h.app());
    h.set(&old);
    assert_eq!(h.refresh(), Done::Unchanged);
    assert_eq!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Unchanged);
    assert_eq!(h.entry(), old);
    assert!(!h.script(LAUNCHER).exists());
}

#[test]
fn python_must_be_a_program_on_the_host() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    let python = h.at.host.join(PYTHON);
    let real = h.at.host.join("usr/bin/python3.14");
    let try_with = |to: Option<&str>, usable: bool| {
        if let Some(to) = to {
            fs::remove_file(&python).unwrap();
            symlink(to, &python).unwrap();
        }
        h.set(&old);
        assert_eq!(h.refresh(), if usable { Done::Written } else { Done::Unchanged }, "{to:?}");
        assert_eq!(h.entry() != old, usable, "{to:?}");
        // An entry that already uses the launcher goes back when Python is gone.
        h.set(&render(h.app(), &Starts::Launcher { bx: "claude".into() }).unwrap());
        assert_eq!(h.refresh(), if usable { Done::Unchanged } else { Done::Written }, "{to:?}");
        assert_eq!(h.entry() == old, !usable, "{to:?}");
    };
    symlink("/usr/bin/python3.14", h.at.host.join("usr/alternative")).unwrap();
    symlink("loop", h.at.host.join("usr/loop")).unwrap();
    // Absolute links start at the host's root, and nothing leads above it.
    for good in ["/usr/bin/python3.14", "../alternative", "/../../usr/./bin/python3.14"] {
        try_with(Some(good), true);
    }
    // The last one is a program here, in the box, but not there.
    for bad in ["/nowhere/python3", "/usr/bin", "/usr/loop", "/usr/bin/python3.14/x", "/bin/sh"] {
        try_with(Some(bad), false);
    }
    try_with(Some("python3.14"), true);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o644)).unwrap();
    try_with(None, false);
    fs::set_permissions(&real, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(&real, "").unwrap();
    try_with(None, false);
}

/// Both scripts are already there and right, so nothing would be written; it still isn't safe.
#[test]
fn matching_scripts_in_a_folder_that_others_can_change_are_refused() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    put_scripts(h.app(), FAKE).unwrap();
    for level in 1..=5 {
        let dir = h.app().ancestors().nth(level).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o777)).unwrap();
        h.set(&old);
        assert!(refresh_at(&h.at, Some(FAKE)).is_err(), "{}", dir.display());
        assert!(install_at(&h.at, Some(FAKE), "claude").is_err());
        assert_eq!(h.entry(), old);
        fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert_eq!(h.refresh(), Done::Written);
}

#[test]
fn matching_scripts_that_others_can_change_are_replaced() {
    let h = home("user");
    put_scripts(h.app(), FAKE).unwrap();
    let ino = |name: &str| fs::metadata(h.script(name)).unwrap().ino();
    let before = ino(LAUNCHER);
    put_scripts(h.app(), FAKE).unwrap();
    assert_eq!(ino(LAUNCHER), before);
    fs::set_permissions(h.script(LAUNCHER), fs::Permissions::from_mode(0o757)).unwrap();
    put_scripts(h.app(), FAKE).unwrap();
    assert_ne!(ino(LAUNCHER), before);
    // Only root can give a file away; the cloud containers that run the proof are root.
    if me() == 0 {
        let before = ino(DIALOG);
        chown(h.script(DIALOG), Some(1000), None).unwrap();
        put_scripts(h.app(), FAKE).unwrap();
        assert_ne!(ino(DIALOG), before);
        assert_eq!(fs::metadata(h.script(DIALOG)).unwrap().uid(), 0);
        // Same for a folder of someone else's.
        let dir = h.app().parent().unwrap();
        chown(dir, Some(1000), None).unwrap();
        assert!(put_scripts(h.app(), FAKE).is_err());
    }
}

#[test]
fn an_install_replaces_the_appimage_s_entry() {
    let h = home("us er");
    for scripts in [None, Some(FAKE)] {
        h.set(&appimage(&h));
        assert_eq!(install_at(&h.at, scripts, "claude").unwrap(), Done::Written);
        assert!(!h.entry().contains("AppImage"));
    }
    let mine = appimage(&h) + "X-Mine=1\n";
    h.set(&mine);
    assert!(matches!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Kept(_)));
    assert_eq!(h.entry(), mine);
}

#[test]
fn a_failure_keeps_the_entry_that_works() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    h.set(&old);
    // A folder where the launcher should go: the dialog is written, the launcher can't be.
    fs::create_dir(h.script(LAUNCHER)).unwrap();
    assert!(refresh_at(&h.at, Some(FAKE)).is_err());
    assert_eq!(h.entry(), old);
    assert_eq!(h.leftovers(), 0);
    fs::remove_dir(h.script(LAUNCHER)).unwrap();

    // Anyone could swap the launcher in a folder that everyone can write.
    let dir = h.app().parent().unwrap();
    fs::set_permissions(dir, fs::Permissions::from_mode(0o777)).unwrap();
    fs::remove_file(h.script(DIALOG)).unwrap();
    assert!(refresh_at(&h.at, Some(FAKE)).is_err());
    assert_eq!(h.entry(), old);
    assert!(!h.script(LAUNCHER).exists());
}

#[test]
fn an_edit_made_meanwhile_wins() {
    let h = home("user");
    let old = v0_1_69("claude", h.app());
    let mine = old.replace("Name=Council", "Name=Mine");
    h.set(&mine);
    let to = Starts::Launcher { bx: "claude".into() };
    assert!(matches!(write_entry(&h.at, h.app(), &to, Some(&old)).unwrap(), Done::Kept(_)));
    assert!(matches!(write_entry(&h.at, h.app(), &to, None).unwrap(), Done::Kept(_)));
    assert_eq!(h.entry(), mine);
}

#[test]
fn installing_writes_council_s_own_entry_and_keeps_yours() {
    let h = home("user");
    assert_eq!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Written);
    let first = h.entry();
    assert!(first.contains(" --box claude --app "));
    assert_eq!(fs::metadata(&h.at.entry).unwrap().mode() & 0o777, 0o644);
    assert_eq!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Unchanged);
    // From another box, and over an entry from scripts/setup-device.sh.
    assert_eq!(install_at(&h.at, Some(FAKE), "dev.box-2").unwrap(), Done::Written);
    assert_eq!(h.entry(), first.replace("claude ", "dev.box-2 "));
    h.set(&page(h.app().to_str().unwrap(), ""));
    assert_eq!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Written);
    assert_eq!(h.entry(), first);

    let mine = first.replace("Name=Council", "Name=Mine");
    h.set(&mine);
    assert!(matches!(install_at(&h.at, Some(FAKE), "claude").unwrap(), Done::Kept(_)));
    assert_eq!(h.entry(), mine);
    for bad in ["", "-r", "a b", "a;b", "a/b", "$(id)", "a\nb"] {
        assert!(install_at(&h.at, Some(FAKE), bad).is_err(), "{bad:?}");
    }
}

#[test]
fn odd_paths_are_quoted_for_the_menu() {
    assert_eq!(exec_arg("/home/a-b_c/x.y").unwrap(), "/home/a-b_c/x.y");
    // The same text as in scripts/proof_tests/test_install.py.
    assert_eq!(exec_arg(r#"/h/a b"c$d`e\f%g'é"#).unwrap(), r#""/h/a b\\"c\\$d\\`e\\\\f%%g'é""#);
    for bad in ["", "a\nb", "a\tb"] {
        assert!(exec_arg(bad).is_err());
    }
    let h = home("Al's 100% $HOME (new)");
    h.set(&v0_1_69("claude", h.app())); // which never started: the path had no quotes
    assert_eq!(h.refresh(), Done::Written);
    assert!(h.entry().contains(r#"Exec=distrobox enter claude -- "/"#) && h.entry().contains(r"Al's 100%% \\$HOME (new)/.local"));
    assert_eq!(h.refresh(), Done::Unchanged);
}

/// The launcher refuses a path or box that it doesn't take, so an entry for one would open nothing but that message.
#[test]
fn what_the_launcher_refuses_keeps_the_direct_entry() {
    let long = "b".repeat(129);
    for (name, bx) in [("us er", "claude"), ("gé", "claude"), ("user", long.as_str())] {
        let h = home(name);
        let direct = render(h.app(), &Starts::Direct { bx: bx.into() }).unwrap();
        h.set(&direct);
        assert_eq!(h.refresh(), Done::Unchanged);
        assert_eq!(h.entry(), direct);
        fs::remove_file(&h.at.entry).unwrap();
        assert_eq!(install_at(&h.at, Some(FAKE), bx).unwrap(), Done::Written);
        assert_eq!(h.entry(), direct);
        assert!(!h.script(LAUNCHER).exists());
        // One that an unreleased build moved goes back.
        h.set(&render(h.app(), &Starts::Launcher { bx: bx.into() }).unwrap());
        assert_eq!(h.refresh(), Done::Written);
        assert_eq!(h.entry(), direct);
    }
}

/// Both sides of that agree: the real launcher gets past its arguments exactly when an entry would use it.
#[test]
fn the_launcher_takes_what_the_menu_entry_gives_it() {
    const PARSE: &str = "import importlib.util, sys\nsys.dont_write_bytecode = True\n\
        spec = importlib.util.spec_from_file_location('launcher', sys.argv[1])\n\
        m = importlib.util.module_from_spec(spec)\nspec.loader.exec_module(m)\n\
        try:\n    m.parse(sys.argv[2:])\nexcept ValueError:\n    sys.exit(7)\n";
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().find(|d| d.join("scripts").join(LAUNCHER).exists()).unwrap().join("scripts").join(LAUNCHER);
    let (b128, b129, path) = ("b".repeat(128), "b".repeat(129), |n: usize| format!("/{}", "a".repeat(n - 1)));
    for (app, bx) in [
        ("/home/a/council", "claude"), ("/var/home/a-b_c/.local/x@1+2:3,4=5/council", "a.b-c_d"), ("/a b/council", "claude"), ("/é/council", "claude"),
        ("/a%b/council", "claude"), ("/a$b/council", "claude"), ("/a~b/council", "claude"), ("/a/council", &b128), ("/a/council", &b129),
        (&path(1024), "claude"), (&path(1025), "claude"),
    ] {
        let code = std::process::Command::new("python3").args(["-B", "-c", PARSE]).arg(&script).args(["--box", bx, "--app", app]).status().unwrap().code();
        assert_eq!(code, Some(if launcher_takes(Path::new(app), bx) { 0 } else { 7 }), "{bx} {app}");
    }
}

/// `/home` is a link to `/var/home` on Bazzite: the entry may hold either path, and keeps it.
#[test]
fn the_other_spelling_of_the_home_folder_is_known() {
    const APP: &str = ".local/share/council/app/council";
    let launcher = |app: &Path| render(app, &Starts::Launcher { bx: "claude".into() }).unwrap();
    // `link` is a link to `real`, as on Bazzite; $HOME may be either.
    for (link, real) in [("home", "var/home"), ("link", "real")] {
        for by_link in [true, false] {
            let mut h = home(&format!("{real}/user"));
            let root = h.app().ancestors().nth(5 + real.split('/').count() + 1).unwrap().to_path_buf();
            symlink(real, root.join(link)).unwrap();
            let (a, b) = (root.join(link).join("user").join(APP), root.join(real).join("user").join(APP));
            h.at.apps = spellings(if by_link { a.clone() } else { b.clone() }, b.clone());
            assert_eq!(h.at.apps.len(), if by_link || link == "home" { 2 } else { 1 });
            for app in h.at.apps.clone() {
                h.set(&v0_1_69("claude", &app));
                assert_eq!(h.refresh(), Done::Written);
                assert_eq!(h.entry(), launcher(&app));
                assert_eq!(h.refresh(), Done::Unchanged);
                assert_eq!(install_at(&h.at, Some(FAKE), "other").unwrap(), Done::Written);
            }
        }
    }
    // Each one's other name, when the box only has one of them.
    let at = |home: &str| Path::new(home).join(APP);
    let (short, long) = (at("/home/nobody-here"), at("/var/home/nobody-here"));
    assert_eq!(spellings(short.clone(), short.clone()), [short.clone(), long.clone()]);
    assert_eq!(spellings(long.clone(), long.clone()), [long.clone(), short]);
    assert_eq!(spellings(at("/root"), at("/root")), [at("/root")]);
    let mut h = home("user");
    let here = h.app().to_path_buf();
    h.at.apps.push(long.clone());
    h.set(&v0_1_69("claude", &long));
    assert_eq!(h.refresh(), Done::Written);
    assert_eq!(h.entry(), launcher(&here));
    // The same name for another folder isn't this Council.
    let h = home("home/user");
    let root = h.app().ancestors().nth(7).unwrap().to_path_buf();
    let app = root.join("var/home/user").join(APP);
    fs::create_dir_all(app.parent().unwrap()).unwrap();
    fs::write(&app, "another").unwrap();
    let real = h.app().canonicalize().unwrap();
    assert!(!spellings(h.app().to_path_buf(), real).contains(&app));
}

/// The launcher is switched on, with programs and not stand-ins or empty files.
#[test]
fn built_in_scripts_are_programs() {
    let s = SCRIPTS.expect("the launcher is switched on");
    for (name, content) in [(LAUNCHER, s.launcher), (DIALOG, s.dialog)] {
        assert!(content.starts_with(b"#!") && content.len() > 500, "{name}");
    }
}

/// What the launcher can go by to see that Council came up: the lock that every version since v0.1.60
/// holds on its database for as long as it runs (docs/startup-packaging.md).
#[test]
fn the_database_lock_tells_a_launcher_that_council_is_open() {
    const PROBE: &str = "import fcntl, os, struct, sys\n\
        with open(sys.argv[1], 'rb') as db:\n\
        \x20   ask = struct.pack('hhqqi', fcntl.F_WRLCK, os.SEEK_SET, 0x40000000, 512, 0)\n\
        \x20   print(struct.unpack('hhqqi', fcntl.fcntl(db, fcntl.F_GETLK, ask))[0] != fcntl.F_UNLCK)\n";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("council.db");
    let open = || {
        let out = std::process::Command::new("python3").args(["-c", PROBE]).arg(&db).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim() == "True"
    };
    let store = crate::store::Store::open_locked(&db, std::time::Duration::ZERO).unwrap();
    assert!(open());
    drop(store);
    assert!(!open());
}
