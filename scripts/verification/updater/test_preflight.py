"""Focused offline regression. Run with python3 -B scripts/verification/updater/test_preflight.py."""

import base64
import json
import shutil
import unittest
from unittest.mock import patch

from preflight import BINARY, REPOSITORY, SIDECAR, TARGET, preflight, read_release, source, version


class ContractTests(unittest.TestCase):
    def test_release_writer(self):
        # Guard the parts of the shell/YAML producer the synthetic fixture depends on.
        # Never execute either file or the embedded Python.
        script = source("scripts/release.sh")
        self.assertIn('git tag -a "v$v"', script)
        workflow = source(".github/workflows/release.yml")
        for fragment in (
            "tauri build --no-bundle",
            f"cp src-tauri/target/release/council out/{BINARY}",
            "cp src-tauri/icons/128x128.png out/council.png",
            f"tauri signer sign out/{BINARY}",
            '"version": tag.lstrip("v")',
            f'"platforms": {{"{TARGET}":',
            f'"signature": open("out/{SIDECAR}").read().strip()',
            '"url": f"https://github.com/${{ github.repository }}/releases/download/{tag}/' + BINARY + '"',
            'open("out/latest.json", "w")',
        ):
            self.assertIn(fragment, workflow)

    def test_installer_and_updater(self):
        installer = source("scripts/install.sh")
        self.assertIn(f'repo="{REPOSITORY}"', installer)
        self.assertIn('tag="${1:-}"', installer)
        self.assertIn('release download ${tag:+"$tag"}', installer)
        self.assertIn(f"--pattern '{BINARY}' --pattern 'council.png'", installer)
        updater = source("src-tauri/src/updater.rs")
        self.assertIn('env!("CARGO_PKG_VERSION")', updater)
        self.assertIn('s.ready.as_deref() != Some(a.version.as_str())', updater)
        self.assertIn("u.download_and_install(", updater)

    def test_source_drift(self):
        for path, before, after in (
            ("package-lock.json", '"version": "', '"version": "9'),
            ("src-tauri/Cargo.lock", 'name = "council"', 'name = "renamed"'),
            ("src-tauri/tauri.conf.json", "/latest.json", "/other.json"),
            ("src-tauri/tauri.conf.json", '"pubkey": "', '"pubkey": "!'),
        ):
            with self.subTest(path=path, field=before):
                modified = source(path).replace(before, after, 1)
                with self.assertRaises(ValueError):
                    read_release(lambda name: modified if name == path else source(name))

    def test_release_versions(self):
        self.assertLess(version("0.1.9"), version("0.1.10"))
        for invalid in ("v1.0.0", "1.0", "1.02.3", "1.0.0-rc1", "1.0.0\n", None):
            with self.subTest(value=invalid), self.assertRaises(ValueError):
                version(invalid)


class CandidateTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.release = read_release()
        cls.tag = f"v{cls.release.version}"

    def setUp(self):
        # Deliberately invalid. Even a structurally consistent candidate must fail closed.
        sig = base64.b64encode(b"synthetic invalid signature")
        self.platform = {
            "signature": sig.decode(),
            "url": f"https://github.com/Indenex/council/releases/download/{self.tag}/council-linux-x86_64",
        }
        self.manifest = {
            "version": self.release.version,
            "notes": f"Council {self.tag}",
            "pub_date": "2026-01-01T00:00:00Z",
            "platforms": {"linux-x86_64": self.platform},
        }
        self.assets = {BINARY: b"synthetic binary", SIDECAR: sig + b"\n", "council.png": b"icon"}

    def check(self, current="0.1.9", ready=None, tag=None):
        files = {"latest.json": json.dumps(self.manifest).encode(), **self.assets}
        return preflight(self.release, tag or self.tag, files, current=current, ready=ready)

    def test_consistent_metadata_does_not_verify_a_signature(self):
        report = self.check()
        self.assertEqual(report["signature"], "rejected" if shutil.which("minisign") else "unavailable")
        self.assertEqual(report["error"], "signature_" + report["signature"])
        self.assertEqual(report["rollback"], {"automatic": False, "manual_tag": "v0.1.9"})
        print(json.dumps(report))

    def test_verifier_failure_preserves_rollback(self):
        with patch("preflight.verify_signature", side_effect=OSError):
            report = self.check()
        self.assertEqual(report["error"], "signature_verifier_error")
        self.assertEqual(report["rollback"]["manual_tag"], "v0.1.9")

    def test_malformed_or_ambiguous_manifest(self):
        valid = json.dumps(self.manifest)
        for raw in ("{", valid.replace('"version":', '"version": "0.0.1", "version":'),
                    valid.replace('"signature":', '"signature": "", "signature":')):
            self.assets["latest.json"] = raw.encode()
            self.assertEqual(self.check()["error"], "invalid_manifest")

    def test_wrong_version_or_tag(self):
        self.assertEqual(self.check(tag=self.release.version)["error"], "tag_mismatch")
        for wrong in (self.tag, "0.0.1", None):
            self.manifest["version"] = wrong
            self.assertEqual(self.check()["error"], "version_mismatch")

    def test_wrong_target(self):
        for targets in (None, {}, {"linux-aarch64": self.platform}, {"linux-x86_64": self.platform, "other": {}}):
            self.manifest["platforms"] = targets
            self.assertEqual(self.check()["error"], "target_mismatch")

    def test_wrong_asset_reference(self):
        url = self.platform["url"]
        for wrong in (url.replace("Indenex/", "Indenex-Studio/"), url.replace(self.tag, "latest"),
                      url.replace("https:", "http:"), url + ".sig", url + "?other", None):
            with self.subTest(url=wrong):
                self.platform["url"] = wrong
                self.assertEqual(self.check()["error"], "asset_url_mismatch")

    def test_missing_release_assets(self):
        files = {"latest.json": json.dumps(self.manifest).encode(), **self.assets}
        for name in files:
            with self.subTest(name=name):
                incomplete = files.copy()
                del incomplete[name]
                report = preflight(self.release, self.tag, incomplete, current="0.1.9")
                self.assertEqual(report["error"], f"missing_asset:{name}")

    def test_missing_or_inconsistent_signature(self):
        del self.platform["signature"]
        self.assertEqual(self.check()["error"], "missing_signature")
        for missing in (None, "", " \t", 1):
            self.platform["signature"] = missing
            self.assertEqual(self.check()["error"], "missing_signature")
        self.platform["signature"] = "wrong"
        self.assertEqual(self.check()["error"], "signature_mismatch")
        self.assets[SIDECAR] = b"wrong"
        self.assertEqual(self.check()["error"], "invalid_signature_encoding")

    def test_stale_or_rollback_candidate(self):
        same = self.release.version
        major, minor, patch = version(same)
        later = f"{major}.{minor}.{patch + 1}"
        for current, ready, error in (
            (same, None, "stale"),
            ("0.1.9", same, "already_ready"),
            (later, None, "rollback_candidate"),
            ("0.1.9", later, "rollback_candidate"),
        ):
            with self.subTest(current=current, ready=ready):
                report = self.check(current, ready)
                self.assertEqual(report["error"], error)
                self.assertEqual(report["retain"], ready or current)
                self.assertEqual(report["signature"], "not_checked")
                self.assertEqual(report["rollback"], {"automatic": False, "manual_tag": f"v{current}"})
                print(json.dumps(report))


if __name__ == "__main__":
    unittest.main()
