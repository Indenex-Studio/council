# Account sign-in: what the provider CLIs support

Handoff for T579 (account sign-in). Research and synthetic fixtures only: nothing here changes the app.

Pinned to Council `afa015e` (v0.1.69) and the official docs as read on 2026-12-27, when the current releases
were Claude Code 2.1.358 and Codex 0.180.0. Council's own CLI notes were recorded on 2.1.351 and 0.178.0.
**No real sign-in or status command was run for this.** Each claim is marked:

- **[doc]** the provider's documentation says so
- **[code]** read in this repository
- **[package]** read in a published package without running it: Codex 0.180.0 from npm, distrobox 1.7.0 from Ubuntu 24.04
- **[review]** found by Council's independent review of this document
- **[noted]** observed earlier and recorded in [cli-notes.md](cli-notes.md)
- **[unverified]** an assumption. The list at the end says how to settle each one.

## What to build

1. **The button starts the provider's own, unmodified CLI**, as an argument list with the account's folder variable:
   `claude auth login` or `codex login`. The CLI opens the browser, receives the callback and stores the sign-in.
   The user clicks, signs in on the provider's page and comes back. They type no command.
2. **"Sign-in saved" needs two things:** the process exits 0, *and* one fresh status check of the *same profile* then
   reports a subscription. Neither is enough alone, and even both don't prove that the provider accepts the sign-in.
3. **Sign in to a separate profile folder whenever a working sign-in is at stake.** `codex login` gives up the existing sign-in
   *before* the new one succeeds, so a cancelled attempt signs that profile out. See [Profiles](#profiles).
4. **If the browser can't return to the CLI, open a real terminal window** running the same command. Don't put a
   field for the provider's code in Council.
5. **Keep it on the computer Council runs on.** Council Remote and paired devices must not start a sign-in. New commands
   are exposed to Remote *by default*, so add every sign-in command to `DESKTOP_ONLY` in `scripts/gen-remote-dispatch.py`. [code]
6. **Allow one sign-in at a time**, across all accounts of both providers. Codex sign-ins started *outside* Council compete too; see
   [The Codex callback port](#the-codex-callback-port).
7. **Two accounts never share a folder**, whatever path or link leads to it.

### Why the CLI and not a sign-in inside Council

| Provider | What the provider says | Consequence |
|---|---|---|
| Anthropic | Third-party developers may not "offer Claude.ai login into their own applications", nor "collect, store, or intermediate Claude.ai credentials or session tokens"; sign-in "must complete through Anthropic's own flow". An end user may sign in to the *unmodified Claude Code binary* with their own subscription. [doc: [legal](https://code.claude.com/docs/en/legal-and-compliance)] | Start Claude Code's own command, and name it that way ("Sign in with Claude Code"). No embedded web view, no copied sign-in page and no code field. Treating the pasted code as a credential is our cautious reading. |
| OpenAI | `codex app-server` can start, report and cancel a ChatGPT sign-in, but its docs now recommend Sign in with ChatGPT, and say app-server authentication "has never been permitted for commercial or hosted services". Existing local or open-source apps may continue. [doc: [app-server](https://learn.chatgpt.com/docs/app-server)] | Use plain `codex login`. Whether a *new* app-server sign-in in Council would be acceptable is unclear, and it isn't needed. |

## Commands

| | Claude | Codex |
|---|---|---|
| Sign in | `claude auth login` | `codex login` |
| Status | `claude auth status --json` | `codex login status` |
| Folder variable | `CLAUDE_CONFIG_DIR` | `CODEX_HOME` |
| Default account | variable **removed**, never set to `~/.claude` [noted] | variable **removed** |
| Named account | absolute path; the CLI doesn't expand `~` [doc] | absolute path that **already exists** [doc] |
| Without a working callback | open the printed URL, paste the code into the terminal [doc] | `codex login --device-auth` (beta), after the user turns on device codes in ChatGPT's security settings [doc] |
| Never use | `--console` (API billing), `setup-token` (prints a one-year token), `-p` | `--with-api-key`, `--with-access-token` |

Sources: Claude [CLI reference](https://code.claude.com/docs/en/cli-reference),
[authentication](https://code.claude.com/docs/en/authentication) and
[login troubleshooting](https://code.claude.com/docs/en/troubleshoot-install#login-and-authentication); Codex
[authentication](https://learn.chatgpt.com/docs/auth), [commands](https://learn.chatgpt.com/docs/developer-commands?surface=cli)
and [environment variables](https://learn.chatgpt.com/docs/config-file/environment-variables).

Don't use `claude login`: since 2.1.345 it only points to `claude auth login`. [doc] The hints in `devices.rs`
(`check_account_with`) still tell the user to run `claude login`. [code]

Use at least Claude Code **2.1.337**. Older versions have relevant faults: before 2.1.318, signing in again removed the
old sign-in before saving the new one; before 2.1.332, `auth login` could report success without saving; 2.1.337
fixed a case of losing the new sign-in. [doc: [errors](https://code.claude.com/docs/en/errors#not-logged-in),
[changelog](https://code.claude.com/docs/en/changelog)] With an older version, say so and offer the update before signing
in again to an account that works. Codex 0.180.0 has the same kind of fault, and no fixed version is known.

## Environment

Remove these for **both** sign-in and status, so that both concern the stored subscription:

```text
Claude: ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_BASE_URL ANTHROPIC_PROFILE
        ANTHROPIC_FEDERATION_RULE_ID ANTHROPIC_ORGANIZATION_ID ANTHROPIC_SERVICE_ACCOUNT_ID
        ANTHROPIC_IDENTITY_TOKEN ANTHROPIC_IDENTITY_TOKEN_FILE ANTHROPIC_WORKSPACE_ID
        CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_OAUTH_REFRESH_TOKEN CLAUDE_CODE_OAUTH_SCOPES
        CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_VERTEX CLAUDE_CODE_USE_FOUNDRY CLAUDECODE
Codex:  OPENAI_API_KEY CODEX_API_KEY CODEX_ACCESS_TOKEN
        OPENAI_FEDERATION_RULE_ID OPENAI_IDENTITY_TOKEN_FILE OPENAI_IDENTITY_TOKEN_SOURCE
        OPENAI_SPIFFE_ID OPENAI_SPIFFE_AUDIENCE SPIFFE_ENDPOINT_SOCKET
        OPENAI_WORKLOAD_IDENTITY_CONTEXT
```

- Claude ranks all of its provider, key and token variables above the stored subscription, and with
  `CLAUDE_CODE_OAUTH_REFRESH_TOKEN` set, `auth login` opens no browser at all. [doc]
- **Workload identity** is a sign-in that a managed computer supplies through the environment, and it overrides the user's own.
  While it is selected, Codex refuses `codex login` and `codex logout` [doc], and status says
  `Logged in using workload identity` [package]. Claude's federation variables rank above the stored subscription, and so does a
  profile in `~/.config/anthropic` whose mode is `oidc_federation`. [doc] Removing variables doesn't undo that profile. Names:
  [Claude](https://platform.claude.com/docs/en/manage-claude/wif-reference),
  [Codex](https://learn.chatgpt.com/docs/config-file/environment-variables), and for the token source and SPIFFE names [package].
- If any of these is set in Council's own environment, an administrator probably did it on purpose. Name the variable, never its
  value, and ask before signing in past it.
- `claude_cloud.rs` already removes most of the Claude list. `setup.rs::run_cmd` and the normal chat and worker
  launches remove only the folder variable. [code] So a cleaned status can say "subscription" while a worker inherits a
  key or workload identity and uses that instead. T579 should use one shared list for sign-in, status and launches. Until
  launches use it too, say that the variable is present and don't call the account ready.
- Settings can still select something else, such as Claude's `apiKeyHelper` or a managed gateway. Report it. Don't edit
  the user's settings.
- Keep the desktop's own variables (`DISPLAY`, `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, `BROWSER`,
  proxy and certificate settings). The CLI needs them to open the browser.

## Reading status

| Result | Claude: from the JSON | Codex: from exit code and whole line |
|---|---|---|
| Subscription stored | `loggedIn: true` and `authMethod: "claude.ai"` | exit 0 and `Logged in using ChatGPT` [noted, package] |
| Signed in another way | `api_key`, `api_key_helper`, `oauth_token`, `third_party` | exit 0 and one of the lines below [package] |
| Signed out | `loggedIn: false` and `authMethod: "none"` | exit 1 and `Not logged in` [noted] |
| Can't tell | `configDirectory` missing or another folder, no JSON, a missing field, an unknown method, a contradiction, a timeout | anything else |

Codex 0.180.0's other lines:

```text
API key configured - <key, partly hidden>
Authentication is checked when you send a request.
```

or `Logged in using ` followed by `access token`, `personal access token`, `workload identity`, `Amazon Bedrock API key` or
`Amazon Bedrock AWS access keys`. Read both stdout and stderr: which one each line uses wasn't checked.

- **Status describes what is stored, not whether it works.** Codex documents exit 0 "when credentials are present" [doc], and its API
  key output says that authentication is only checked with a request [package]. A sign-in that was revoked, expired on the server
  or lost its plan can still read as signed in. Say "Sign-in saved", not "working". Only a real prompt shows
  more, so keep the test prompt a separate, explicit button. Usage limits don't show either [noted].
- **Check `configDirectory` first for Claude.** It names the folder the CLI really used (2.1.268 or later). [doc] It must be an absolute path to
  the account's folder, or to `~/.claude` for the default account. User or managed settings can set `CLAUDE_CONFIG_DIR` too [doc], so the
  answer may be about another profile. When it differs or is missing, the result is "can't tell", whatever `loggedIn` says, signed out
  included. Compare the folders themselves (device and inode), not the text: `/home/me` and `/var/home/me` can be one folder, and a link
  can be pointed elsewhere between two checks. A folder that doesn't exist yet is compared by its resolved path.
  Council's parser ignores the field today. [code] Codex's status names no folder, so there the variable passed to it is all there is.
- **A contradiction is "can't tell".** Don't pick the friendlier half. Claude: signed in with `authMethod: "none"` or a non-zero exit;
  signed out with another method. Codex: more than one line about the sign-in, on either stream; a signed-in line with a
  non-zero exit; `Not logged in` with exit 0. The order of the lines and streams must not matter.
- **Signed in is not the same as subscribed.** `parse_claude_status` reports `signed_in: true` for an API key too. `parse_codex_status`
  accepts any `Logged in ...` line, including workload identity and Bedrock. It reads the API key line as an error and
  shows it, part of the key included. [code] So T579 needs the four results above, and Council's own words instead of the
  CLI's raw line.
- **Claude's exit code doesn't decide.** For signed out the docs say 1 and Council's notes recorded 0, so accept both there. It only counts
  as a contradiction, as above.
- "Can't tell" is never shown as signed out, and never starts a sign-in by itself.
- `subscriptionType` appears in Council's notes and parser but not in the documented fields. Show it, don't depend on it.
- **Check once when the CLI exits. Don't poll.** Versions before 2.1.317 could sign the user out when a status command ended during
  a token refresh [doc], and Council kills a status check after 20 s [code].
- Codex's documented structured alternative is app-server `account/read` with `refreshToken: false`, which returns
  `account.type` (`chatgpt`, `apiKey`, ...) and `planType` without starting a sign-in. It is worth using if the text proves unstable.

## After the process ends

How the process ended and what the profile holds now are two separate facts. Show both. Take a status snapshot before starting, in
memory only, and compare it with the fresh one.

**First, how it ended:** exit 0 with a subscription is "Sign-in saved." Exit 0 with anything else is "The sign-in couldn't be confirmed." A
failure is "That sign-in didn't finish." After Cancel it is "Cancelled."

**Then, what the profile holds.** These rows apply after a cancel or failure as well, because the browser may have finished first:

| Fresh status | Compared with before | Tell the user |
|---|---|---|
| Subscription | It had none | "Signed in as <email>." |
| Subscription | Same email | "The sign-in for <email> is still saved." Not proof that it is the same organization or that it still works |
| Subscription | **Another email** | "This profile is now signed in as <new>, not <old>." Never call it the earlier sign-in, not even after Cancel |
| Subscription | Either email or the earlier status is unknown. Always so for Codex's text | "A sign-in is saved, but Council can't tell which account it is, or whether it still works." |
| Another method | | "This is signed in another way, not with your subscription." |
| Signed out | | "Not signed in." If it was signed in before, say that the attempt removed it |
| Can't tell | | "The state of this sign-in is unknown." Offer Check again |

Offer the test prompt after every subscription row, and Try again after the others. When the account changed or can't be told, don't start new work
on it until the user confirms the account: Council's name for the account may no longer fit who is signed in. Running
workers in that folder are affected too. Cancel can't undo the change, and Council must not try to by signing out.
Codex's text has no email, but `account/read` does.

**Cancel and retry.** Start the CLI in its own process group. On Cancel, on closing Council, or after a limit of about 10
minutes, send SIGTERM to the group, then SIGKILL after a few seconds, wait for it to exit, and only then check status once. Retry starts
a fresh process with the same folder. Never reuse an old URL or code. For Codex, expect the profile's earlier sign-in to be gone
as soon as the command has started. For Claude, the docs say the old one is kept until the new one is saved (2.1.318 or later), but not what
stopping the command does [unverified]. Never run `logout`, delete files or clear a folder to "reset". Claude's
logout also removes saved MCP sign-ins and plugin secrets. [doc]

**Output.** Read stdout and stderr so the CLI can't block, keep them in memory only until it exits, and never write
them to logs, the database, Remote or a bug report. They contain a sign-in URL and possibly a one-time code. Keep stdin open and
write nothing to it. Codex also writes its own `codex-login.log`. [doc] Don't read or attach it.

## Profiles

- **New account:** make a new private folder (mode 0700), such as `~/.claude-work` or `~/.codex-work`. Sign in there, then save the
  account in Council once status confirms it. `account_add` needs the folder to exist. [code] Keep the folder after a
  failure and reuse it for the retry.
- **One folder, one account.** Before adding or signing in, compare the folder with every other account of that provider *and* the provider's
  default folder, even when the default isn't in Council. Refuse it when it is the same folder on disk, or lies inside or around one.
  Two accounts on one folder look separate, but a sign-in to either replaces or removes both. `account_add` and `Store::add_account` compare
  only the text, so a link, `/home` against `/var/home`, or a link to `~/.codex` gets through today. [code]
- **Never set `CLAUDE_CONFIG_DIR` to a link to `~/.claude`.** `configDirectory` then resolves to the right folder, but the CLI looks for
  `.claude.json` in another place than for the default account. [noted] Status can't show this, so the check above has to.
- Resolve the folder when the sign-in starts and again before the final check. If it leads elsewhere now, the result is "can't tell".
- **Codex account that already works:** `codex login` in 0.180.0 can revoke and clear the existing sign-in before the browser step
  succeeds. [review; the package has the matching message `failed to clear existing auth before login`] Cancelling, closing the tab
  or a network fault then leaves the profile signed out, and revoking can't be undone by restoring a file. Running workers and
  the user's own terminal lose it too. So:
  - Offer **Add another account** in a new folder, not **Sign in again**. The old profile stays as it is until the new one is confirmed.
  - Offer signing in to the same folder only when it is already signed out or a prompt was refused. If the user still wants it for a
    working account, first say: "This signs this account out now, even if you cancel." Refuse while its workers are running.
  - Don't silently point an existing Council account at the new folder. Codex keeps its sessions and settings in the old one [doc], so
    chats couldn't be resumed. Let the user pick the new account for new work and remove the old one.
- **Claude account that already works:** signing in again replaces the profile's sign-in when it succeeds, for workers and the user's
  terminal as well. Ask first, and use a new folder for a *different* account.
- **Claude on Linux** stores the sign-in in the profile folder, so folders are separate. On macOS it uses the Keychain with
  one entry per folder, or a file in the folder if the Keychain refuses. [doc] One exception: a Console sign-in without an API key is
  stored outside the folder and is shared by every profile. [doc]
- **Codex** stores to `CODEX_HOME/auth.json` by default. `cli_auth_credentials_store` can choose `keyring`, `auto` or
  `ephemeral`. [doc: [sample config](https://learn.chatgpt.com/docs/config-file/config-sample)] Three consequences:
  - With `ephemeral`, a finished `codex login` leaves nothing for the next process.
  - With `keyring`, each `CODEX_HOME` has an entry of its own, named after that folder's path, so two folders don't overwrite each other.
    [review; the package has the matching `Codex Auth` service and `cli|` prefix] A folder that is moved or renamed loses
    its entry. A container without a keyring service can't use this setting, and `auto` falls back to the file. [doc]
  - Chat seats run with `--ignore-user-config` [code], which may also ignore this setting, so status could say signed in while
    a chat seat finds nothing [unverified].

**Existing gap, outside this task:** `devices.rs::check_account` parses Codex's `auth.json`, which holds tokens, to compare account
ids. [code] That contradicts the README ("never reads the credential files") and finds nothing with a keyring. T579 shouldn't build
on it.

## Distrobox and the browser

Council and both CLIs run inside the box (`scripts/install.sh`), and the browser is normally on the host.

- **Callback:** distrobox shares the host's network unless the box was made with `--unshare-netns` or `--unshare-all`
  [doc: [distrobox create](https://distrobox.it/usage/distrobox-create/)], so the host browser can reach the CLI's `localhost`.
  No port forwarding or change to the box should be needed.
- **Never let Council install `host-spawn`.** `distrobox-host-exec` needs that helper. When it is missing or older than expected and there is no
  terminal, the script answers its own question with yes, downloads the helper from GitHub and installs it in the box with `sudo`. [package]
  Closing its input doesn't help, and it has no option to say no. So check before anything that could reach it:
  1. `distrobox-host-exec --version` prints the version it wants (`host-spawn: 1.5.0`) and exits without installing. [package]
  2. `host-spawn` must be on `PATH`, and `host-spawn --version` must be at least that.
  3. If either check fails, don't call `distrobox-host-exec`. Show the command to copy, and say that opening the page may
     install the helper. That is the user's decision.
- **Opening the browser:** Council already opens links from the box with `xdg-open` [code], which suggests the CLIs can too
  [unverified]. In a box without its own `xdg-open`, distrobox makes that name a link to `distrobox-host-exec` [package], so opening a
  page can start the same installation. Resolve `xdg-open` first. If it leads to `distrobox-host-exec` and the check above fails,
  don't start the sign-in from the button. If nothing opens, offer the terminal window, where the CLI prints its URL.
- **Terminal window:** the fallback runs on the host and re-enters the box. Only after the check passes, call `host-spawn` itself, which has no
  installer. As an argument list, with no shell string:

```text
host-spawn --no-pty <host terminal> <its "run this" option>
  distrobox enter <box> -- env -u ANTHROPIC_API_KEY ... CLAUDE_CONFIG_DIR=/home/user/.claude-work <claude> auth login
```

  `distrobox-host-exec` first points `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` at the same paths under `/run/host` [package]; do the
  same for this one process. For the default account use `env -u CLAUDE_CONFIG_DIR`. `<box>` is `CONTAINER_ID`, and `<claude>` is the path
  Council already found. Which terminal the user has, and its option, must be detected. [unverified] The terminal process may return
  before the CLI does, so its exit code means nothing: use a **Check again** button and the status before and after. If no terminal is found, show
  the command to copy as the last resort.
- **Existing gap, outside this task:** `remote/tailscale.rs` and `remote/cloudflare.rs` call `distrobox-host-exec` without a terminal and
  without this check. [code] They could trigger the installation today.

### The Codex callback port

Codex receives the browser on `localhost:1455` by default. [doc] There is one such port for the whole computer, and the box shares it with the
host. Council's own "one at a time" doesn't cover a `codex login` in a terminal, the ChatGPT app or an editor extension. Codex 0.180.0 contains
a `GET /cancel` request and the messages `Login cancelled` and `Port ... is already in use`. [package] We read these as: a new sign-in asks the one
that holds the port to stop, and gives up if the port stays taken [unverified]. So plan for both directions:

- **Council's sign-in can end someone else's.** Before starting, see whether anything listens on that port on `127.0.0.1`. If so, don't start:
  "Another Codex sign-in seems to be open. Finish or close it, then try again." Nothing is lost at that point, whereas a started `codex login`
  may already have removed the profile's sign-in. Only look at whether the port is taken. Don't send it a request, and never stop the program that holds it.
- **Someone else's sign-in can end Council's.** The check can't prevent that. The process then fails although nobody pressed Cancel. Treat it as
  a failure, not as a cancel, and check status as usual. The profile may be signed out now.
- **After Cancel, wait until the process is gone** before allowing another sign-in, also of another profile. Tell the user to close the old browser
  tab: if they finish it later, it reaches whichever sign-in holds the port by then. It should be refused there [unverified], but it can confuse.
- Don't retry by itself. Two programs that both retry would keep ending each other's sign-ins.
- Claude's documented flow names no fixed port, so a Claude and a Codex sign-in aren't known to compete. One at a time is still simpler to follow.

**Other computers.** Over SSH the callback goes to that computer and the browser may open on the wrong one. Leave this out of T579's first
version: show "Sign in on <device>". Copying a sign-in between computers is not a substitute. Anthropic says to sign in on each
one. [doc]

## When the user still has to act

- On the provider's page: choosing the account, password, passkey, two-factor, SSO, consent. Council never does these.
- Pasting a Claude code, or turning on and entering a Codex device code, when the callback fails.
- When their organization restricts the sign-in method, or hasn't given them Claude Code or Codex access.
- When an API key helper, gateway, workload identity or keyring setting of their own is in the way.
- When a stored Claude sign-in ends. Use doesn't extend it [doc], so show `loginExpiresAt` and offer the same button early.

## Fixtures

- [`account_status_cases.json`](../src-tauri/tests/fakes/account_status_cases.json): 42 synthetic outputs with the result Council
  should reach, usable from Rust with `include_str!` after replacing `{folder}`. Each says where its wording comes from. It also holds the list of
  credential variables to remove. A test keeps that list equal to the one above.
- [`fake_account_cli.py`](../src-tauri/tests/fakes/fake_account_cli.py): symlink it as `claude` or `codex`. It acts out success, a second
  account, an API key, refusal, a sign-in that wasn't saved, false success, waiting for cancel, a browser that finished just before the
  cancel, and a hanging status, with a separate state for each profile. All `codex` symlinks in one folder share one callback port: a second sign-in
  ends the waiting one, and `callback_busy` stands for another program on the port.
  As `codex` it clears the profile's sign-in as soon as a sign-in starts, like 0.180.0. As `claude` it keeps it until a new one is stored.
  The default folder may be missing, as on first use, and is made by the first sign-in; a folder named in `CODEX_HOME` must exist. Unsupported
  arguments exit 64 and change nothing. Each call records the names of all listed credential variables it was given, never their values, so a T579
  test can require that list to be empty.
- `scripts/proof_tests/test_account_fakes.py` checks both and holds small reference versions of the rules: `classify` (status), `clashes`
  (folders) and `holds` (what changed). It runs with the proof.

```python
(tmp / "claude").symlink_to(FAKES / "fake_account_cli.py")
(tmp / "login").write_text("denied")   # the next sign-in fails
# run with HOME=tmp, claude_path = tmp/"claude"
```

They test Council's handling. They are no evidence of how the real CLIs behave.

## Still to verify

Only the user can settle these, with their own real sign-in on their computer. Until then, keep the terminal fallback in the first version.

| # | Question | If the answer is no |
|---|---|---|
| 1 | Does each sign-in command work with piped output, without a terminal? Claude's docs say it reads the code from standard input, but don't promise this. | Give it a pseudo-terminal, as `claude_cloud.rs` does, or always use the terminal window |
| 2 | Does the CLI open the host's browser from the user's box, and does the callback return? | Terminal window |
| 3 | Which host terminal is there, and how is it given a command? | Show the command to copy |
| 4 | Does stopping `claude auth login` leave the earlier sign-in intact? (`codex login` doesn't.) | Treat Claude like Codex: a new folder for any account that works |
| 5 | With `keyring` set, do Codex chat seats, which ignore the user's settings, find the sign-in? | Say that Council needs Codex's default file storage |
| 6 | Does a second Codex sign-in really end the first one, and is a late browser tab refused? | The check before starting is still right; drop the hint about closing the tab |
| 7 | Does Codex make a missing default `~/.codex` itself on first use? Its docs only require a folder named in `CODEX_HOME` to exist. | Make the default folder before starting |
