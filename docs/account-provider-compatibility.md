# Account sign-in: what the provider CLIs support

Handoff for T579 (account sign-in). Research and synthetic fixtures only: nothing here changes the app.

Pinned to Council `afa015e` (v0.1.69) and the official docs as read on 2026-12-27, when the current releases
were Claude Code 2.1.358 and Codex 0.180.0. Council's own CLI notes were recorded on 2.1.351 and 0.178.0.
**No real sign-in or status command was run for this.** Each claim is marked:

- **[doc]** the provider's documentation says so
- **[code]** read in this repository
- **[noted]** observed earlier and recorded in [cli-notes.md](cli-notes.md)
- **[unverified]** an assumption. The list at the end says how to settle each one.

## What to build

1. **The button starts the provider's own, unmodified CLI**, as an argument list with the account's folder variable:
   `claude auth login` or `codex login`. The CLI opens the browser, receives the callback and stores the sign-in.
   The user clicks, signs in on the provider's page and comes back. They type no command.
2. **Success needs two things:** the process exits 0, *and* one fresh status check then reports a subscription.
   Neither is enough alone.
3. **If the browser can't return to the CLI, open a real terminal window** running the same command. Don't put a
   field for the provider's code in Council.
4. **Keep it on the computer Council runs on.** Council Remote and paired devices must not start a sign-in. New commands
   are exposed to Remote *by default*, so add every sign-in command to `DESKTOP_ONLY` in `scripts/gen-remote-dispatch.py`. [code]
5. **Allow one sign-in at a time**, across all accounts of both providers.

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
in again to an account that works. No equivalent Codex minimum was found.

## Environment

Remove these for **both** sign-in and status, so that both concern the stored subscription:

```text
Claude: ANTHROPIC_API_KEY ANTHROPIC_AUTH_TOKEN ANTHROPIC_BASE_URL ANTHROPIC_PROFILE
        ANTHROPIC_FEDERATION_RULE_ID ANTHROPIC_ORGANIZATION_ID
        CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_OAUTH_REFRESH_TOKEN CLAUDE_CODE_OAUTH_SCOPES
        CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_VERTEX CLAUDE_CODE_USE_FOUNDRY CLAUDECODE
Codex:  OPENAI_API_KEY CODEX_API_KEY CODEX_ACCESS_TOKEN
```

- Claude ranks all of its provider, key and token variables above the stored subscription, and with
  `CLAUDE_CODE_OAUTH_REFRESH_TOKEN` set, `auth login` opens no browser at all. [doc]
- `claude_cloud.rs` already removes most of the Claude list. `setup.rs::run_cmd` and the normal chat and worker
  launches remove only the folder variable. [code] So a cleaned status can say "subscription" while a worker inherits a
  key and uses that instead. T579 should use one shared list, or show that the variable is present.
- Settings can still select something else, such as Claude's `apiKeyHelper` or a managed gateway. Report it. Don't edit
  the user's settings.
- Keep the desktop's own variables (`DISPLAY`, `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, `BROWSER`,
  proxy and certificate settings). The CLI needs them to open the browser.

## Reading status

| Result | Claude: from the JSON | Codex: from exit code and line |
|---|---|---|
| Subscription | `loggedIn: true` and `authMethod: "claude.ai"` | exit 0 and `Logged in using ChatGPT` [noted] |
| Signed in another way | `api_key`, `api_key_helper`, `oauth_token`, `third_party` | exit 0 and an API key line (wording [unverified]) |
| Signed out | `loggedIn: false` | non-zero exit and `Not logged in` [noted] |
| Can't tell | no JSON, a missing field, an unknown method, a timeout | anything else |

- **Signed in is not the same as subscribed.** `parse_claude_status` and `parse_codex_status` currently report
  `signed_in: true` for an API key too. [code] Billing would differ, so T579 needs the four results above.
- **Don't use Claude's exit code.** The docs say 1 when signed out; Council's notes recorded 0. The JSON works for both.
- "Can't tell" is never shown as signed out, and never starts a sign-in by itself.
- `subscriptionType` appears in Council's notes and parser but not in the documented fields. Show it, don't depend on it.
- Status says nothing about usage limits [noted], and a stored sign-in can still be refused by the server. Only a real prompt
  shows that, so keep the test prompt a separate, explicit button.
- **Check once when the CLI exits. Don't poll.** Versions before 2.1.317 could sign the user out when a status command ended during
  a token refresh [doc], and Council kills a status check after 20 s [code].
- Codex's documented structured alternative is app-server `account/read` with `refreshToken: false`, which returns
  `account.type` (`chatgpt`, `apiKey`, ...) and `planType` without starting a sign-in. It is worth using if the text proves unstable.
- Show Council's own words, not the CLI's raw line, which might include part of a key [unverified].

## After the process ends

| Process | Fresh status | Tell the user |
|---|---|---|
| Exit 0 | Subscription | Signed in. If the email changed from before, say which account it is now |
| Exit 0 | Another method | "This signed in with an API key, not your subscription." Offer to try again |
| Exit 0 | Signed out or can't tell | "The sign-in couldn't be confirmed." Offer Check again and Try again |
| Failed | Subscription, same as before | "That sign-in didn't finish. Your earlier sign-in still works." |
| Failed | Signed out | "Not signed in." Offer Try again |
| Failed | Can't tell | "The sign-in didn't finish, and its state is unknown." Offer Check again |
| Cancelled | Any | "Cancelled", then the actual state. The browser may have finished first |

A failed attempt next to a valid earlier sign-in is the easy one to get wrong: status alone would report success. Take a status
snapshot before starting, in memory only. Claude's includes an email, so a different account or the same account in two profiles
can be noticed. Codex's text has no email; `account/read` does.

**Cancel and retry.** Start the CLI in its own process group. On Cancel, on closing Council, or after a limit of about 10
minutes, send SIGTERM to the group, then SIGKILL after a few seconds, wait for it to exit, and check status once. Retry starts
a fresh process with the same folder. Never reuse an old URL or code. Neither provider documents what stopping the command
leaves behind [unverified], so rely on the status, and never run `logout`, delete files or clear a folder to "reset". Claude's
logout also removes saved MCP sign-ins and plugin secrets. [doc]

**Output.** Read stdout and stderr so the CLI can't block, keep them in memory only until it exits, and never write
them to logs, the database, Remote or a bug report. They contain a sign-in URL and possibly a one-time code. Keep stdin open and
write nothing to it. Codex also writes its own `codex-login.log`. [doc] Don't read or attach it.

## Profiles

- **New account:** make a new private folder (mode 0700), such as `~/.claude-work` or `~/.codex-work`. Sign in there, then save the
  account in Council once status confirms it. `account_add` needs the folder to exist. [code] Keep the folder after a
  failure and reuse it for the retry.
- **Account that already works:** signing in again replaces that profile's sign-in, for running workers and for the user's own
  terminal too. Ask first, and prefer a new folder when the user wants a *different* account.
- **Claude on Linux** stores the sign-in in the profile folder, so folders are separate. On macOS it uses the Keychain with
  one entry per folder, or a file in the folder if the Keychain refuses. [doc] One exception: a Console sign-in without an API key is
  stored outside the folder and is shared by every profile. [doc]
- **Codex** stores to `CODEX_HOME/auth.json` by default. `cli_auth_credentials_store` can choose `keyring`, `auto` or
  `ephemeral`. [doc: [sample config](https://learn.chatgpt.com/docs/config-file/config-sample)] Three consequences:
  - With `ephemeral`, a finished `codex login` leaves nothing for the next process.
  - Whether keyring entries are separate for each `CODEX_HOME` isn't documented [unverified]. Recheck the *other* Codex
    accounts after a sign-in that used the keyring.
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
- **Port:** Codex uses `localhost:1455` by default. [doc] With a shared network, another Codex sign-in *anywhere on the
  computer* can hold it. Hence one sign-in at a time, and "finish or close the other Codex sign-in" as the hint for a quick failure.
- **Opening the browser:** Council already opens links from the box with `xdg-open` [code], which suggests the CLIs can too
  [unverified]. If nothing opens, offer the terminal window, where the CLI prints its URL.
- **Terminal window:** the fallback runs on the host and re-enters the box. As an argument list, with no shell string:

```text
distrobox-host-exec <host terminal> <its "run this" option>
  distrobox enter <box> -- env -u ANTHROPIC_API_KEY ... CLAUDE_CONFIG_DIR=/home/user/.claude-work <claude> auth login
```

  For the default account use `env -u CLAUDE_CONFIG_DIR`. `<box>` is `CONTAINER_ID`, and `<claude>` is the path Council already found.
  Which terminal the user has, and its option, must be detected. [unverified] The terminal process may return before the CLI
  does, so its exit code means nothing: use a **Check again** button and the status before and after. If no terminal is found, show the
  command to copy as the last resort.

**Other computers.** Over SSH the callback goes to that computer and the browser may open on the wrong one. Leave this out of T579's first
version: show "Sign in on <device>". Copying a sign-in between computers is not a substitute. Anthropic says to sign in on each
one. [doc]

## When the user still has to act

- On the provider's page: choosing the account, password, passkey, two-factor, SSO, consent. Council never does these.
- Pasting a Claude code, or turning on and entering a Codex device code, when the callback fails.
- When their organization restricts the sign-in method, or hasn't given them Claude Code or Codex access.
- When an API key helper, gateway or keyring setting of their own is in the way.
- When a stored Claude sign-in ends. Use doesn't extend it [doc], so show `loginExpiresAt` and offer the same button early.

## Fixtures

- [`account_status_cases.json`](../src-tauri/tests/fakes/account_status_cases.json): 21 synthetic outputs with the result Council
  should reach, usable from Rust with `include_str!`. Each says whether its wording is documented, recorded or assumed.
- [`fake_account_cli.py`](../src-tauri/tests/fakes/fake_account_cli.py): symlink it as `claude` or `codex`. It acts out success, a second
  account, an API key, refusal, a sign-in that wasn't saved, false success, waiting for cancel and a hanging status, with a separate state for each profile.
  It records which credential variables it was given, never their values.
- `scripts/proof_tests/test_account_fakes.py` checks both and holds a small reference version of the status rules. It runs with the proof.

```python
(tmp / "claude").symlink_to(FAKES / "fake_account_cli.py")
(tmp / "login").write_text("denied")   # the next sign-in fails; the old state stays
# run with HOME=tmp, claude_path = tmp/"claude"
```

They test Council's handling. They are no evidence of how the real CLIs behave.

## Still to verify

Only the user can settle 1 to 4, with their own real sign-in on their computer. Until then, keep the terminal fallback in the first version.

| # | Question | If the answer is no |
|---|---|---|
| 1 | Does each sign-in command work with piped output, without a terminal? Claude's docs say it reads the code from standard input, but don't promise this. | Give it a pseudo-terminal, as `claude_cloud.rs` does, or always use the terminal window |
| 2 | Does the CLI open the host's browser from the user's box, and does the callback return? | Terminal window |
| 3 | Which host terminal is there, and how is it given a command? | Show the command to copy |
| 4 | Does stopping `claude auth login` or `codex login` leave the earlier sign-in intact? | Always sign in to a new folder, then switch |
| 5 | What are Codex's exact lines for an API key and an access token? | They already fall into "can't tell", or use `account/read` |
| 6 | Are Codex keyring entries separate for each folder, and do chat seats see them? | Say that Council needs Codex's default file storage for several accounts |
