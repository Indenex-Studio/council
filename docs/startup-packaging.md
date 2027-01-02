# The menu entry and the startup launcher

On Bazzite, KDE starts Council inside a distrobox. Up to v0.1.69 the menu entry runs `distrobox enter`
directly, so when the container doesn't start, nothing visible happens. This page covers how a host-side
launcher gets onto computers that already have Council, and what keeps working meanwhile.

**State:** switched on in the code, and **not released yet**. The first release with it is pending: until one is published, no
installed Council has the launcher. What was put together, and how it was checked: [startup-integration.md](startup-integration.md).

## How it gets there

`council-launcher.py` and `council-startup-dialog.py` are built into the Council executable. They arrive with
the signed release and its update check, and nothing else is downloaded. Council
([shortcut/mod.rs](../src-tauri/src/shortcut/mod.rs)) writes them beside itself in `~/.local/share/council/app/`, dialog
first, then the menu entry last:

```ini
Exec=/usr/bin/python3 <app folder>/council-launcher.py --box claude --app <app folder>/council
```

Each file is replaced in one step, so a crash or a full disk leaves the old one. Council writes only in folders
that the user owns and that not everybody can change. For the launcher that holds for every folder from the home
folder down, and for both scripts, also when the right ones are already there. A folder that the user's group can
change is accepted, because that is Fedora's default.

| Situation | What happens to the menu entry |
|---|---|
| v0.1.69 updates itself | v0.1.69 only swaps the executable. The new version moves the entry when it first opens, and keeps its box |
| First install, or reinstall with `scripts/install.sh` | The new executable writes it (`council shortcut --box NAME`) |
| Install of a chosen version up to v0.1.69 | Such a version would open its window on that command, so `install.sh` looks for `council-shortcut-v1` in the file first and writes the direct entry itself. That also replaces a launcher entry, because such a version doesn't look after the launcher's files. A later version moves it back at its first start |
| Any step of `install.sh` fails | The Council that was there comes back, together with its launcher files and its entry. What wasn't there before is removed |
| Entry of the AppImage (v0.1.0 to v0.1.2) | `install.sh` replaces it. The AppImage itself stays, because something of the user's may still start it, and the script says so |
| Entry with the home folder's other name (`/home` and `/var/home` on Bazzite) | Recognised as the same. An update keeps the name it had, unless the box doesn't have it |
| An old `install.sh` writes the direct entry again | Moved at the next start |
| Changed by hand in any way, a link, a file with a second (hard) link, or write-protected | Never touched. `install.sh` says that it kept it |
| Deleted | Not made again by an update; `install.sh` makes it |
| `scripts/setup-device.sh` (no distrobox) | Starts the app directly, as before. An entry that is already there stays, except the one with an unquoted path from v0.1.69 and one cut off by an interrupted setup |
| `/usr/bin/python3` on the host isn't a program the user can start | Stays direct, or goes back to it |
| The app's path has a space or another character that the launcher refuses, or the box's name is over 128 long | Stays direct, or goes back to it. An unquoted path from v0.1.69, which never started, gets its quotes |

"Changed by hand" means that the whole text isn't exactly what Council writes for this app folder.
`council node` and `~/.local/bin/council` don't use the menu entry.

If the launcher itself fails, right-click Council in the menu: **Open without startup checks** runs the old
command. To go back for good, make that the entry's own command in the menu editor; Council then leaves it alone.

A new launcher reaches the disk when the new Council first opens, so one start late.

## Downloads

`install.sh` and `setup-device.sh` now check the release's signature against the key in `tauri.conf.json` before
anything is replaced, and need `openssl` for it. The signature covers the file, not its version number.
Edge builds are unsigned, so `install.sh edge` refuses them and changes nothing. Signing them would need a change to
the build workflow.

## The switch, and checking it

`SCRIPTS` in `src-tauri/src/shortcut/mod.rs` holds both scripts. `None` switches the launcher off: updates then touch no
entry, and installs write the direct one.

After a change to the scripts, `shortcut/` or `install.sh`, run `python3 scripts/startup-packaging-check.py` and
[startup-regression](../scripts/startup-regression/README.md) with `--council`, then the proof. The check exports the commit and the
last `main` without the launcher to a temporary folder and builds both there from scratch (about ten minutes, 4 GB). The older one
then updates itself to the newer through its own updater, from a release on this machine that is signed with a key made for the run, after
refusing it with a wrong signature ([what that shows](startup-integration.md#the-update-with-the-real-updater)). Then it looks at the
entry and opens the app in other states, where every start has to take the database lock and write the scripts itself.

What the packaging expects of the launcher:

- It takes `--box NAME --app ABSOLUTE_PATH` and nothing else, and needs only the host's Python 3.
- It finds the dialog beside itself (`__file__`). Both files may be replaced while it runs.
- **Don't take the app's exit for a failed start.** When Council updates at launch it exits with code 0 within
  seconds and starts its new version inside the box. The launcher sees only the first one end.
- **To see that Council is open**, look at the lock on `council.db` in `$XDG_DATA_HOME/council` or
  `~/.local/share/council`. Every version since v0.1.60 holds it from before its window opens until it ends, so
  no new handshake is needed and older versions work. Only ask (`F_GETLK`, write lock, 512 bytes from
  `0x40000000`); taking the lock, even briefly, could stop Council from starting. `shortcut/tests.rs` has the
  tested Python. Any other program that has the database open looks the same, it says nothing about the window,
  and it is free for a moment during a restart.
- **A second start is safe.** Council waits 15 seconds for the lock, then says that its data is in use and quits
  with code 1. A Retry while the first start is still coming up ends that way, so look at the lock before trying again.

## Not covered

- Shortcuts outside the app menu (desktop, autostart, copies under other names) keep running the old command. It
  still works. Taskbar pins and favourites point at the menu entry and follow it.
- A distrobox with its own home folder: `install.sh` has always written the entry into that home, where KDE
  doesn't look.
- Why Podman failed with code 125, and why the box's log stayed empty, isn't known. Nothing here assumes a cause.
