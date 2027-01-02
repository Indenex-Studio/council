#!/usr/bin/env python3
"""Rehearse the update to the startup launcher with the real app and its real updater, in a cloud container
(docs/startup-packaging.md).

    python3 scripts/startup-packaging-check.py

Builds two versions in a temporary folder: BEFORE, the last main without the launcher, and this commit with a higher version
number. The first is installed in an empty home folder that has the menu entry of v0.1.69. Its own updater then finds the
second in a made-up release on this machine. It has to refuse that twice, signed with another key and altered after signing,
and then to install it, quit and start it. After that the entry is looked at, and the app opened again in different states.

The release is signed with a key made for the run. Only the exported copies are told of that key and of the release's address,
in their tauri.conf.json, so what this commit ships knows neither. Nothing here can reach the real release: the only
certificate that the app is given is the one of this run's own server.

In a commit without the launcher and dialog, the export gets stand-ins, which only write down how they were started, and the
entry is started the way a desktop does. With the real ones, scripts/startup-regression/ starts it. No container, account or
real desktop is involved, and nothing in this checkout is used or changed. It compiles everything from scratch, which takes
about ten minutes and 4 GB.
Exit codes as for scripts/proof.py: 0 passed, 1 failed, 2 can't run here.
"""
import contextlib
import ctypes
import datetime
import fcntl
import hashlib
import http.client
import http.server
import json
import os
import re
import shutil
import signal
import socket
import sqlite3
import ssl
import struct
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import uuid
from pathlib import Path

sys.dont_write_bytecode = True  # a cache folder here would count as an uncommitted change
import proof  # noqa: E402

OFF = "const SCRIPTS: Option<Scripts> = None;"
ON = """const SCRIPTS: Option<Scripts> = Some(Scripts {
    launcher: include_bytes!("../../../scripts/council-launcher.py"),
    dialog: include_bytes!("../../../scripts/council-startup-dialog.py"),
});"""
STAND_IN = """#!/usr/bin/env python3
# Stand-in for {name}, made by scripts/startup-packaging-check.py. {filler}
import json, sys
json.dump(sys.argv, open(__file__ + ".started", "w"))
"""
NAMES = ("council-launcher.py", "council-startup-dialog.py")
OLD = b"# from an older version\n"
BEFORE = "72dcb38b641d653723ffca2aad12f15a19a54353"  # main at 0.15.1, the last one without the launcher
ENTRY = "[Desktop Entry]\nType=Application\nName=Council\nComment=Claude and ChatGPT together, locally\n" \
        "Exec=distrobox enter claude -- {app}\nIcon=council\nTerminal=false\nCategories=Utility;Development;\nStartupWMClass=council\n"
SOON = 120  # for what has to happen. Only a failure ever waits that long


def need(ok, what):
    print(f"{'ok  ' if ok else 'FAIL'} {what}", flush=True)
    if not ok:
        sys.exit(1)


def export(commit, tree):
    """The commit's own files: no worktree, and nothing uncommitted, ignored or built."""
    tree.mkdir()
    packed = tree.with_name("source.tar")
    subprocess.run(["git", "archive", f"--output={packed}", commit], cwd=proof.ROOT, check=True)
    with tarfile.open(packed) as tar:
        tar.extractall(tree, filter="data")
    packed.unlink()


def run(command, **options):
    done = subprocess.run(command, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, **options)
    if done.returncode:
        print(done.stdout.decode(errors="replace")[-4000:])
        need(False, " ".join(command[:4]))


class Release:
    """A made-up GitHub release on this machine, over https and with GitHub's redirects, signed with a key of this run."""

    def __init__(self, folder):
        folder.mkdir()
        self.folder, self.files, self.asked = folder, {}, []
        ca, server = folder / "ca.pem", folder / "server.pem"
        # An authority and a certificate of its own, as the app's TLS library takes no certificate that is both.
        run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2",
             "-subj", "/CN=Council rehearsal", "-keyout", str(folder / "ca.key"), "-out", str(ca)])
        run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2",
             "-subj", "/CN=127.0.0.1", "-addext", "subjectAltName=IP:127.0.0.1", "-addext", "basicConstraints=critical,CA:FALSE",
             "-CA", str(ca), "-CAkey", str(folder / "ca.key"), "-keyout", str(folder / "server.key"), "-out", str(server)])
        self.ca = ca
        release = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                found = release.files.get(self.path)
                if isinstance(found, str):
                    self.send_response(302)
                    self.send_header("Location", found)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                self.send_response(200 if found is not None else 404)
                self.send_header("Content-Length", str(len(found or b"")))
                self.end_headers()
                self.wfile.write(found or b"")
                release.asked.append((self.path, len(found or b"")))  # only once all of it was sent

            def log_message(self, *args):
                pass
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(server, folder / "server.key")

        class Server(http.server.ThreadingHTTPServer):
            daemon_threads = True

            def finish_request(self, request, client):  # the handshake in the request's own thread
                with context.wrap_socket(request, server_side=True) as secure:
                    self.RequestHandlerClass(secure, client, self)

            def handle_error(self, request, client):
                release.asked.append((f"broken connection: {sys.exc_info()[1]!r}", 0))
        self.server = Server(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.base = f"https://127.0.0.1:{self.server.server_address[1]}"
        self.address = f"{self.base}/releases/latest/download/latest.json"

    def key(self, tree, name):
        """A new signing key, made the way the project's was: (private key file, public key)."""
        path = self.folder / name
        run(["npx", "tauri", "signer", "generate", "--ci", "-p", "", "-w", str(path)], cwd=tree)
        return path, path.with_name(f"{name}.pub").read_text().strip()

    def sign(self, tree, key, app, name):
        """As release.yml does it. Returns the signature."""
        file = self.folder / name
        file.write_bytes(app)
        env = {k: v for k, v in os.environ.items() if not k.startswith("TAURI_")}
        run(["npx", "tauri", "signer", "sign", "-f", str(key), "-p", "", str(file)], cwd=tree, env=env)
        file.unlink()
        return file.with_name(f"{name}.sig").read_text().strip()

    def offer(self, version, app, signature):
        """Publish this as the latest release, with the latest.json that release.yml writes."""
        tag = f"/releases/download/v{version}"
        latest = {"version": version, "notes": f"Council v{version}", "pub_date": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
                  "platforms": {"linux-x86_64": {"signature": signature, "url": f"{self.base}{tag}/council-linux-x86_64"}}}
        self.files = {"/releases/latest/download/latest.json": f"{self.base}{tag}/latest.json", f"{tag}/latest.json": json.dumps(latest, indent=2).encode(),
                      f"{tag}/council-linux-x86_64": f"{self.base}/assets/council", "/assets/council": app}
        self.asked = []

    def downloads(self):
        return [size for path, size in self.asked if path == "/assets/council"]


def checkout(commit, tree):
    """The commit's own files with the packages it locks, which the signing command is one of."""
    export(commit, tree)
    run(["npm", "ci", "--no-audit", "--no-fund"], cwd=tree)


def prepare(tree, public, address, version=None):
    """Let this exported copy alone trust the run's key and look at its release. Returns whether its launcher scripts are
    stand-ins."""
    source, config = tree / "src-tauri/src/shortcut/mod.rs", tree / "src-tauri/tauri.conf.json"
    given = json.loads(config.read_text())
    if version:
        given["version"] = version
        cargo = tree / "src-tauri/Cargo.toml"
        cargo.write_text(re.sub(r'(?m)^version = "[^"]*"', f'version = "{version}"', cargo.read_text(), count=1))
    given["plugins"]["updater"] = {**given["plugins"]["updater"], "pubkey": public, "endpoints": [address]}
    config.write_text(json.dumps(given, indent=2) + "\n")
    if not source.exists():
        return None
    there = [(tree / "scripts" / n).exists() for n in NAMES]
    if any(there) != all(there):
        need(False, "both scripts are in the repository, or neither")
    if not all(there):
        for n in NAMES:
            (tree / "scripts" / n).write_text(STAND_IN.format(name=n, filler="." * 500))
        need(OFF in source.read_text(), "the launcher is off while its scripts are missing")
        source.write_text(source.read_text().replace(OFF, ON))
    return not all(there)


def build(tree, public, address, real):
    """The app of an exported tree, as bytes."""
    target = tree.with_name("target")
    # Without debug information and incremental state, which nothing here uses: less to write.
    env = {**os.environ, "CARGO_TARGET_DIR": str(target), "CARGO_INCREMENTAL": "0", "CARGO_PROFILE_DEV_DEBUG": "0"}
    run(["npx", "tauri", "build", "--debug", "--no-bundle"], cwd=tree, env=env)
    app = (target / "debug/council").read_bytes()
    need(public.encode() in app and address.encode() in app, "the build trusts this run's key, at this run's address")
    need(not any(x.encode() in app for x in (real["pubkey"], *real["endpoints"])), "and neither the project's key nor its real address")
    return app


def lock_holder(db):
    """The process that holds Council's lock on its database (docs/startup-packaging.md), else None."""
    try:
        with open(db, "rb") as f:
            ask = struct.pack("hhqqi", fcntl.F_WRLCK, os.SEEK_SET, 0x40000000, 512, 0)
            kind, _, _, _, pid = struct.unpack("hhqqi", fcntl.fcntl(f, fcntl.F_GETLK, ask))
            return None if kind == fcntl.F_UNLCK else pid
    except FileNotFoundError:
        return None


def supervise(app, db, wait="60"):
    """Runs inside the virtual desktop: start the app, see that this very start came up, let its entry settle, stop
    it. The database of an earlier start doesn't count: this process must hold the lock, and must have written the
    launcher pair, which was missing or OLD until now."""
    scripts = [Path(app).with_name(n) for n in NAMES]

    def fail(why):
        print(why)  # apart from what the app and the desktop say, which goes to stderr
        sys.exit(1)

    def written():
        return [s.exists() and s.read_bytes() != OLD for s in scripts]

    if lock_holder(db) or any(written()):
        fail("something of an earlier start is still there")
    child = subprocess.Popen([app], stdout=sys.stderr)
    try:
        end = time.monotonic() + float(wait)
        while not (lock_holder(db) == child.pid and all(written())):
            if child.poll() is not None:
                fail(f"the app ended with code {child.returncode} before it was ready")
            if time.monotonic() > end:
                fail("the app wasn't ready in time")
            time.sleep(0.1)
        time.sleep(2)  # the entry is written right after the scripts
        if child.poll() is not None:
            fail(f"the app ended with code {child.returncode} after it was ready")
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(15)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


def hold(app, folder):
    """Runs inside the virtual desktop: start the app and keep the desktop for whatever it starts after itself, until the
    file `stop` appears. Then end those, and nothing else. Writes down how the app itself ended."""
    folder = Path(folder)
    ctypes.CDLL(None).prctl(36, 1, 0, 0, 0)  # PR_SET_CHILD_SUBREAPER: what it leaves behind becomes ours

    def write(name, number):
        (folder / f"{name}.new").write_text(str(number))
        (folder / f"{name}.new").rename(folder / name)

    def children():
        return [int(p) for p in Path(f"/proc/self/task/{os.getpid()}/children").read_text().split()]
    first = subprocess.Popen([app], stdout=sys.stderr).pid
    write("pid", first)
    ask, until = signal.SIGTERM, 0
    while True:
        with contextlib.suppress(ChildProcessError):
            while (ended := os.waitpid(-1, os.WNOHANG))[0]:
                if ended[0] == first:
                    write("code", os.waitstatus_to_exitcode(ended[1]))
        if (folder / "stop").exists():
            if not children():
                return
            if time.monotonic() > until:
                for pid in children():  # not waited for yet, so still the same process
                    with contextlib.suppress(ProcessLookupError):
                        os.kill(pid, ask)
                ask, until = signal.SIGKILL, time.monotonic() + 15
        time.sleep(0.05)


def window(command, auth):
    """proof.window(), with a key file of ours: xvfb-run now and then fails to remove the folder of its own one, and
    then exits with 5 whatever the command did."""
    auth.touch()
    argv = proof.window(command)
    at = argv.index("-a") + 1
    return [*argv[:at], "-f", str(auth), *argv[at:]]


# What the updater says is asked through Council's own Council Remote, which is on in these home folders, at 127.0.0.1,
# with a device of ours paired.

def remote(settings):
    """Turn it on, and leave everything else as it comes: automatic updates are on. Returns the port."""
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    settings.parent.mkdir(parents=True, exist_ok=True)
    settings.write_text(f"remote_enabled = true\nremote_port = {port}\n")
    return port


def pair(db, device):
    """While Council is closed: it keeps its database to itself."""
    with contextlib.closing(sqlite3.connect(db, timeout=30)) as c, c:
        c.execute("INSERT INTO remote_devices(id, name, key_hash, created_at, last_seen) VALUES ('rehearsal', 'rehearsal', ?, 0, 0)",
                  (hashlib.sha256(device.encode()).hexdigest(),))


def says(port, device):
    """What the updater says now, or None while it doesn't answer."""
    ask = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        ask.request("POST", "/api/invoke/update_status", headers={"Cookie": f"council_key={device}", "x-council": "1"})
        return json.loads(ask.getresponse().read()).get("ok")
    except (OSError, http.client.HTTPException, ValueError):
        return None
    finally:
        ask.close()


class Installed:
    """A home folder with an installed Council and the menu entry of v0.1.69."""

    def __init__(self, home, app, release):
        share = home / ".local/share"
        self.home, self.release = home, release
        self.app, self.entry, self.db = share / "council/app/council", share / "applications/council.desktop", home / "data/council/council.db"
        self.app.parent.mkdir(parents=True)
        self.entry.parent.mkdir()
        self.app.write_bytes(app)
        self.app.chmod(0o755)
        self.entry.write_text(ENTRY.format(app=self.app))
        self.port, self.device = remote(home / "config/council/settings.toml"), uuid.uuid4().hex
        # The only certificate it can trust is the made-up release's, and desktop() passes on no proxy.
        self.paired = home.with_name("paired.db")  # a new database of the old version's, with only our device in it
        self.env = proof.desktop(home, SSL_CERT_FILE=str(release.ca))

    def says(self):
        return says(self.port, self.device)

    @contextlib.contextmanager
    def open(self):
        """The app, started once. Yields a function that waits for something to become true of it."""
        folder = Path(tempfile.mkdtemp(prefix="open-", dir=self.home.parent))
        command = [sys.executable, "-B", __file__, "--hold", str(self.app), str(folder)]
        with open(folder / "output", "wb") as output:
            holder = subprocess.Popen(window(command, folder / "xauthority"), env=self.env, stdin=subprocess.DEVNULL, stdout=output, stderr=output)

        def wait(what, condition):
            end = time.monotonic() + SOON
            while not (got := condition()):
                if time.monotonic() > end or holder.poll() is not None:
                    print((folder / "output").read_text(errors="replace")[-3000:], f"It says {self.says()}, and asked for {self.release.asked}", sep="\n")
                    need(False, what)
                time.sleep(0.1)
            return got

        def number(name):
            return int((folder / name).read_text()) if (folder / name).exists() else None
        try:
            yield wait, number
        finally:
            (folder / "stop").touch()
            holder.wait(60)


def update(before, after, signature, refusals, release, home, scripts, versions):
    """From the last version without the launcher to this one, by its own updater. Returns the home folder after it."""
    here, (old, new) = Installed(home, before, release), versions
    direct = here.entry.read_text()

    def unchanged():
        return here.app.read_bytes() == before and here.entry.read_text() == direct and [p.name for p in here.app.parent.iterdir()] == ["council"]

    release.offer(old, before, "")
    with here.open() as (wait, number):
        pid = wait(f"{old} opened", lambda: here.db.exists() and number("pid") and lock_holder(here.db) == number("pid") and number("pid"))
        wait("its updater asked for the latest release", lambda: release.asked)
        need(lock_holder(here.db) == pid, "and it stays open")
    pair(here.db, here.device)
    shutil.copy2(here.db, here.paired)
    with here.open() as (wait, number):
        said = wait("its updater looked", lambda: (s := here.says()) and s["checked_at"] and s)
        need(said["current"] == old and said["supported"] and said["auto"] and not (said["error"] or said["available"] or said["ready"]),
             f"{old} looks for updates by itself, and finds none newer than itself")
        need(lock_holder(here.db) == number("pid") and not release.downloads() and unchanged(), "so it downloads nothing and stays open")

    for what, app, wrong, why in refusals:
        release.offer(new, app, wrong)
        with here.open() as (wait, number):
            said = wait(f"an answer about {what}", lambda: (s := here.says()) and s["error"] and not s["installing"] and s)
            need(release.downloads() == [len(app)], f"{what}: {old} downloaded all of it")
            need("Download or signature check failed" in said["error"] and why in said["error"], f'and refused it: "{said["error"]}"')
            need(said["current"] == old and not said["ready"] and lock_holder(here.db) == number("pid") and number("code") is None, "the old version stays open")
            need(unchanged(), "the program and its menu entry are as they were, with nothing beside them")

    release.offer(new, after, signature)
    with here.open() as (wait, number):
        code = wait(f"{old} quits by itself", lambda: number("code") is not None and [number("code")])
        need(code == [0] and release.downloads() == [len(after)], f"{old} downloaded {new}, signed with the right key, and quit with code 0")
        need(here.app.read_bytes() == after and os.access(here.app, os.X_OK), "the new program took the old one's place")
        pid = wait("the new version starts", lambda: (p := lock_holder(here.db)) and p != number("pid") and p)
        said = wait("its updater looked", lambda: (s := here.says()) and s["current"] == new and s["checked_at"] and s)
        need(os.path.samefile(f"/proc/{pid}/exe", here.app), f"{old} started the new program, and that holds the database")
        need(not (said["error"] or said["available"] or said["ready"]) and len(release.downloads()) == 1 and lock_holder(here.db) == pid,
             f"{new} finds nothing newer and stays open")
        wait("the menu entry moved", lambda: here.entry.read_text() != direct)
        text = here.entry.read_text()
        need(f"{here.app.with_name(NAMES[0])} --box claude --app {here.app}\n" in text, "after the restart the v0.1.69 menu entry starts the launcher")
        need(all(here.app.with_name(n).read_bytes() == (scripts / n).read_bytes() for n in NAMES), "both scripts are beside the app, unchanged")
    need(all(path.startswith(("/releases/", "/assets/")) for path, _ in release.asked), "nothing went wrong on the way")
    return here


def behind_launcher(app, paired, device, scripts, old, new):
    """Runs inside the virtual desktop: the same update while the real launcher has the old version open, on the synthetic
    host of scripts/startup-regression/. Distrobox and Podman are its stand-ins, Council and its updater are real."""
    sys.path.insert(0, str(Path(__file__).resolve().parent / "startup-regression"))
    import fakehost
    scripts = Path(scripts)
    host = fakehost.Host(scripts / NAMES[0], real_dialog=scripts / NAMES[1], status="running")
    try:
        db = host.home / ".local/share/council/council.db"
        for made_up in db.parent.glob("council.db*"):
            made_up.unlink()
        shutil.copy2(app, host.app)
        shutil.copy2(paired, db)
        port = remote(host.home / ".config/council/settings.toml")
        launcher = host.launch(**{k: os.environ[k] for k in ("DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS", "SSL_CERT_FILE", "LIBGL_ALWAYS_SOFTWARE",
                                                             "WEBKIT_DISABLE_COMPOSITING_MODE") if k in os.environ})

        def wait(what, condition):
            got = host.wait(condition, SOON)
            if not got:
                print(launcher.out.read_text(errors="replace")[-2000:], host.calls()[-5:], host.dialogs(), sep="\n")
            need(got, what)
            return got
        first = wait(f"the launcher opened {old}", lambda: lock_holder(db))
        need(os.path.samefile(f"/proc/{first}/exe", host.app) and fakehost.below(first, os.getpid()), "the real one, as a process of this rehearsal")
        second = wait(f"it updated itself to {new}, quit and started that", lambda: (p := lock_holder(db)) and p != first and p)
        wait("the old one is gone", lambda: not fakehost.alive(first))  # it starts the new one as its very last step
        need(os.path.samefile(f"/proc/{second}/exe", host.app), "and the new program is the one that is open")
        code = wait("the launcher ended", lambda: launcher.poll() is not None and [launcher.poll()])
        said = wait("its updater looked", lambda: (s := says(port, device)) and s["checked_at"] and s)
        need(said["current"] == new and not (said["error"] or said["available"] or said["ready"]) and lock_holder(db) == second, f"{new} stays open")
        need(code == [0] and not host.dialogs() and not host.messages(), "the launcher took that for no failure: exit code 0, no window, no message")
        need(not [c for c in host.calls() if c["kind"] in ("destructive", "unsafe", "private", "unmodelled")] and not [g for g in host.read("guard.jsonl") if g["bad"]],
             "and ended, stopped or removed nothing")
    finally:
        host.close()


def launched(before, after, signature, here, folder, scripts, versions):
    release = here.release
    folder.mkdir()
    (folder / "council").write_bytes(before)
    (folder / "council").chmod(0o755)
    release.offer(versions[1], after, signature)
    command = [sys.executable, "-B", __file__, "--behind-launcher", str(folder / "council"), str(here.paired), here.device, str(scripts), *versions]
    done = subprocess.run(window(command, folder / "xauthority"), env=proof.desktop(folder / "home", SSL_CERT_FILE=str(release.ca)),
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace", timeout=6 * SOON)
    print(done.stdout, end="" if not done.returncode else f"\n{done.stderr[-3000:]}\n", flush=True)
    need(not done.returncode and release.downloads() == [len(after)], "the update behind the launcher took one download")


def rehearse(here, stand_ins):
    """Open the updated app again, in different states."""
    app, entry, home, env = here.app, here.entry, here.home, here.env

    def open_app(what):
        """Once, until the entry is settled. Later starts find old scripts to replace, and show themselves that way."""
        for n in NAMES:
            if app.with_name(n).exists():
                app.with_name(n).write_bytes(OLD)
        command = [sys.executable, "-B", __file__, "--supervise", str(app), str(here.db)]
        done = subprocess.run(window(command, home.with_name("xauthority")), env=env, timeout=150,
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, errors="replace")
        if done.returncode:
            print(done.stderr[-2000:], done.stdout, sep="\n")
        need(not done.returncode, f"{what}: the app came up and stayed open")

    new = entry.read_text()
    if shutil.which("desktop-file-validate"):
        need(not subprocess.run(["desktop-file-validate", str(entry)], capture_output=True).returncode, "desktop-file-validate accepts the entry")
    open_app("next start")
    need(entry.read_text() == new, "the next start changes nothing")

    # Changed by hand, and it starts the launcher: the scripts are kept up to date, the entry isn't touched.
    mine = new + "X-Mine=1\n"
    entry.write_text(mine)
    open_app("start with an entry changed by hand")
    need(entry.read_text() == mine, "an entry changed by hand stays")
    entry.unlink()
    done = subprocess.run([str(app), "shortcut", "--box", "claude"], env=env, capture_output=True, text=True, timeout=60)
    need(done.returncode == 0 and entry.read_text() == new, "a reinstall writes the same entry")

    if not stand_ins:
        print("     (not started: the real launcher would look for a real container)")
    elif not shutil.which("gio"):
        print("     (not started: gio isn't installed)")
    else:
        subprocess.run(["dbus-run-session", "--", "gio", "launch", str(entry)], env=env, check=True, timeout=60)
        told = app.with_name("council-launcher.py.started")
        for _ in range(50):
            if told.exists() and told.stat().st_size:
                break
            time.sleep(0.1)
        need(told.exists() and json.loads(told.read_text()) == [str(app.with_name("council-launcher.py")), "--box", "claude", "--app", str(app)],
             "starting the entry runs the launcher with --box and --app, the path in one piece")


def refused(built, home):
    """A home folder whose path the launcher doesn't take keeps the direct entry, now with quotes."""
    share = home / ".local/share"
    app, entry = share / "council/app/council", share / "applications/council.desktop"
    app.parent.mkdir(parents=True)
    app.write_bytes(built)
    app.chmod(0o755)
    done = subprocess.run([str(app), "shortcut", "--box", "claude"], env=proof.desktop(home), capture_output=True, text=True, timeout=60)
    need(done.returncode == 0 and 'Exec=distrobox enter claude -- "/' in entry.read_text() and "launcher" not in entry.read_text(),
         "an unusual home folder gets the direct entry")
    need(not any(app.with_name(n).exists() for n in NAMES), "and no launcher")


def main():
    why = proof.refuse_reason(os.environ, proof.git("status", "--porcelain"), True, "")
    if why:
        proof.cannot(why)
    if subprocess.run(["git", "cat-file", "-e", f"{BEFORE}^{{commit}}"], cwd=proof.ROOT, capture_output=True).returncode:
        proof.cannot(f"The version to update from isn't in this checkout: git fetch origin {BEFORE}")
    with tempfile.TemporaryDirectory(prefix="council-startup-", ignore_cleanup_errors=True) as folder:
        folder = Path(folder)
        release, last, tree = Release(folder / "release"), folder / "before", folder / "tree"
        config = json.loads(proof.git("show", "HEAD:src-tauri/tauri.conf.json"))
        old = json.loads(proof.git("show", f"{BEFORE}:src-tauri/tauri.conf.json"))["version"]
        major, minor, _ = config["version"].split(".")
        new = f"{major}.{int(minor) + 1}.0"
        checkout(BEFORE, last)
        checkout("HEAD", tree)
        key, public = release.key(tree, "key")
        other, _ = release.key(tree, "another-key")
        prepare(last, public, release.address)
        stand_ins = prepare(tree, public, release.address, new)
        print(f"Commit {proof.git('rev-parse', 'HEAD')} as {new}, with {'stand-in' if stand_ins else 'the real'} launcher scripts, "
              f"updated from {BEFORE}, {old}", flush=True)
        before, after = (build(t, public, release.address, config["plugins"]["updater"]) for t in (last, tree))
        good = release.sign(tree, key, after, "council-linux-x86_64")
        refusals = [("signed with another key", after, release.sign(tree, other, after, "council-linux-x86_64"), "different key"),
                    ("altered after signing", after + b"\0", good, "verification failed")]
        here = update(before, after, good, refusals, release, folder / "home", tree / "scripts", (old, new))
        rehearse(here, stand_ins)
        if not stand_ins:
            launched(before, after, good, here, folder / "launched", tree / "scripts", (old, new))
        refused(after, folder / "home of $USER 100%")
    print("Passed.")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--supervise"]:  # started by open_app()
        supervise(*sys.argv[2:])
    elif sys.argv[1:2] == ["--hold"]:  # by Installed.open()
        hold(*sys.argv[2:])
    elif sys.argv[1:2] == ["--behind-launcher"]:  # by launched()
        behind_launcher(*sys.argv[2:])
    else:
        main()
