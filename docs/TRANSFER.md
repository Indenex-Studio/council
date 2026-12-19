# Council repository transfer

- [ ] **Before moving**, pause releases and cloud jobs. Record the main commit, latest tag and release assets. Confirm the destination name is free, the owner can transfer to Indenex-Studio and the signing key is backed up securely.
- [ ] **Owner only**, use GitHub’s Transfer ownership on `Indenex/council` and accept in Indenex-Studio if prompted. Keep the repository public. Leave the old path vacant to preserve redirects. Check main, tags, releases and permissions against the original.
- [ ] **Reconnect** each user-managed clone, including device clones, with `git remote set-url origin git@github.com:Indenex-Studio/council.git` (or HTTPS). Verify with `git ls-remote origin refs/heads/main`. Update the Council project's GitHub repo and saved instructions. Grant the Codex GitHub app access, select the transferred repo in Codex Cloud and confirm the project's cloud environment ID and a fresh main checkout. Leave private backup repos and Council-managed launchers alone. Each cloud launch checks out the configured repository in a fresh directory. Leave earlier directories and Git locks intact while any process may still be using them.
- [ ] **Check installed clients** after transfer and again after the first authorized release. Older binaries still request the first URL below. Follow HTTPS redirects with `curl -fsSL` for both and compare the returned manifests.

  - https://github.com/Indenex/council/releases/latest/download/latest.json
  - https://github.com/Indenex-Studio/council/releases/latest/download/latest.json

  Confirm the expected version and nonempty Linux signature. Fetch `platforms.linux-x86_64.url` and verify the same signed binary downloads through both owners' `/releases/download/v<version>/council-linux-x86_64` paths. Existing manifests may still point to the old owner. If redirects fail, pause rollout and arrange manual installation of a verified Studio build for affected users.
- [ ] **Before publishing**, confirm organization Actions policy allows the release workflow, tag pushes and `contents: write`. Verify the existing `TAURI_SIGNING_PRIVATE_KEY` secret is available without displaying it. Keep the same key, embedded public key and app identifier. The workflow uses `github.repository` for asset URLs.
- [ ] **At the next approved release**, confirm the manifest points directly at Indenex-Studio. Test an old installation on a spare device through signature verification and restart, then confirm the updated app checks the Studio endpoint.
