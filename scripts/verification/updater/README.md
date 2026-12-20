# Offline updater preflight

From the repository root, run the focused regression with Python 3.11+ on Linux.

```sh
python3 -B scripts/verification/updater/test_preflight.py -v
```

The tests read the five version files staged by `scripts/release.sh` and check
the producer and consumer conventions in `.github/workflows/release.yml`,
`scripts/install.sh`, `src-tauri/tauri.conf.json` and `src-tauri/src/updater.rs`.
The workflow uses the publishing repository in its URL. The configured update
channel and installer expect `Indenex/council`, even in a Studio checkout.
The Linux release contains `latest.json`, `council-linux-x86_64`, its `.sig`
and `council.png`. All candidate files and version scenarios are synthetic
and stay in RAM. No release, installer or updater code runs.

A zero exit means the regression behaved as expected. The JSON lines describe
blocked candidates. The newer fixture has matching metadata and a deliberately
invalid signature. If `minisign` is on PATH, the check passes the decoded
signature, configured public key and synthetic binary to it for verification
and expects rejection. Otherwise it reports `signature_unavailable`. Neither
outcome authenticates a release. Council itself delegates verification to
Tauri during download and installation.

`current` is the running version. `ready` is already installed for the next
launch. Council suppresses an exact repeat of `ready`. This preflight also
flags versions below it as rollback candidates. `retain` identifies the
installed version to keep. `rollback.manual_tag` records the running version's
tag for a possible manual reinstall. The check neither confirms that tag's
availability nor attempts a rollback.
