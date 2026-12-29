# Account sign-in: what the provider CLIs support

The research behind Settings → Accounts → **Continue with Claude / ChatGPT** and **Sign in again**
(`src-tauri/src/signin.rs`, `src/lib/accountSignin/`). It was written before the feature, as the handoff for T579.

## What was built, and where it differs

Checked on 2026-12-29 with the real Claude Code 2.1.358 and Codex 0.180.0 in a cloud container, never signed in: both sign-in
commands work without a terminal, open the browser through `xdg-open`, wait, and end when asked to stop. That answers question 1 of
[Still to verify](#still-to-verify). **No real account has been signed in through Council yet**, so the other questions are open.

- **The user's Claude settings:** Council doesn't look at `settings.json` or `.env`, and doesn't refuse a profile because one exists.
  It asks the CLI's status before and after instead, and refuses when that names another folder or another kind of sign-in.
- **Shared Anthropic profiles:** sign-in and status run without `ANTHROPIC_CONFIG_DIR`. Council doesn't give each account one of its own.
- **Workers** still get Council's own environment. When it holds one of the variables below, the user is told by name before saving.
- **Codex port:** when 1455 is taken, the sign-in doesn't start. The user closes the other program and tries again.
- **Terminal:** Council shows the command to copy and opens no window. In a Distrobox the command enters the box first.
- **Work on the account waits.** While an account is signed in to again, its workers, coordinators and replies wait and go on afterwards. In the
  terminal step that lasts 30 minutes at most. A message to a Claude web session waits 10 minutes at most, then says that it wasn't sent. A sign-in is refused while any of them runs (`account_gate.rs`).
- **The same Claude account twice** is allowed after a warning that names the other one, by email. Codex tells no email, so there the user is
  told what to look out for. A Codex sign-in that started in a terminal over an existing one can't be confirmed; a test prompt is offered.
- **Stopping** signals the program and any CLI behind it, found by a mark in its environment and its arguments, but not the browser they
  opened. After five seconds they are killed. (A CLI behind a script that hid its own arguments would be missed; 2.1.358 doesn't.) If one is still there, Council says that it couldn't close the sign-in.
- **After Cancel** Council checks the profile again and says what it holds now, since the browser may have finished just before.
- **Leaving Settings → Accounts** cancels the sign-in. An unfinished new folder is used again while it is signed out, and never
  deleted. A signed-in one that the user doesn't add stays too, and Council says where.

## The research

Research and synthetic fixtures only.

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
   In a terminal window there is no exit code to go by, so it stays pending until the user says it is done; see
   [The terminal window stays pending](#the-terminal-window-stays-pending).
3. **Check the profile first.** Stop if Claude's status is about another profile. Otherwise sign in to a fresh, signed-out profile, or ask
   before replacing. `codex login` gives up the existing sign-in *before* the new one
   succeeds, so a cancelled attempt signs that profile out. "Signed out" doesn't show that there is nothing to lose. See
   [Profiles](#profiles).
4. **If the button doesn't get through, open a real terminal window.** The command there depends on what failed; see
   [When the browser step fails](#when-the-browser-step-fails). Don't put a field for the provider's code in Council.
5. **Keep it on the computer Council runs on.** Council Remote and paired devices must not start a sign-in. New commands
   are exposed to Remote *by default*, so add every sign-in command to `DESKTOP_ONLY` in `scripts/gen-remote-dispatch.py`. [code]
6. **Allow one sign-in at a time**, across all accounts of both providers. Codex sign-ins started *outside* Council compete too; see
   [The Codex callback port](#the-codex-callback-port).
7. **Two accounts never share a folder or a sign-in file**, whatever path or link leads to it. When a profile's own files make that uncertain,
   refuse instead of guessing.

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
| Callback unreachable | open the printed URL, paste the code into the terminal [doc] | `codex login --device-auth` (beta), after the user turns on device codes in ChatGPT's security settings [doc] |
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
        CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_VERTEX CLAUDE_CODE_USE_FOUNDRY
        CLAUDE_CODE_USE_MANTLE CLAUDE_CODE_USE_ANTHROPIC_AWS CLAUDE_CODE_USE_ANTHROPIC_GOOGLE_CLOUD
        ANTHROPIC_CUSTOM_HEADERS CLAUDE_CODE_SIMPLE CLAUDE_SECURESTORAGE_CONFIG_DIR CLAUDECODE
Codex:  OPENAI_API_KEY CODEX_API_KEY CODEX_ACCESS_TOKEN
        OPENAI_FEDERATION_RULE_ID OPENAI_IDENTITY_TOKEN_FILE OPENAI_IDENTITY_TOKEN_SOURCE
        OPENAI_SPIFFE_ID OPENAI_SPIFFE_AUDIENCE SPIFFE_ENDPOINT_SOCKET
        OPENAI_WORKLOAD_IDENTITY_CONTEXT
        CODEX_REFRESH_TOKEN_URL_OVERRIDE CODEX_REVOKE_TOKEN_URL_OVERRIDE
        CODEX_APP_SERVER_LOGIN_ISSUER CODEX_APP_SERVER_LOGIN_CLIENT_ID
```

- Claude ranks all of its provider, key and token variables above the stored subscription, and with
  `CLAUDE_CODE_OAUTH_REFRESH_TOKEN` set, `auth login` opens no browser at all. [doc]
- Any `CLAUDE_CODE_USE_...` provider switch sends requests to that provider instead of the subscription. The list has all six in the
  [environment reference](https://code.claude.com/docs/en/env-vars) of 2026-12-28; check it again when the supported version
  changes. Keys of a single provider, such as `ANTHROPIC_FOUNDRY_API_KEY`, aren't listed: we expect them to matter only with its switch. [unverified]
- `ANTHROPIC_CUSTOM_HEADERS` adds headers to every request [doc], which can include one that authenticates. Status may not show it
  [unverified], so look at the variable itself.
- `CLAUDE_CODE_SIMPLE` is the same as `--bare`; see [below](#claude_code_simple).
- `CLAUDE_SECURESTORAGE_CONFIG_DIR` is in Claude Code 2.1.358 [package] but in none of its docs. By its name it moves stored sign-ins away from
  `CLAUDE_CONFIG_DIR` [unverified]. Two profiles would then share one sign-in while `configDirectory` still matches, so status can't show it.
- The last four Codex names are in the 0.180.0 package only. By their names they send token refresh, revocation and sign-in to another server. [unverified]
- **Workload identity** is a sign-in that a managed computer supplies through the environment, and it overrides the user's own.
  While it is selected, Codex refuses `codex login` and `codex logout` [doc], and status says
  `Logged in using workload identity` [package]. Claude's federation variables rank above the stored subscription. [doc] Claude's
  shared profiles can do the same without any variable; see below. Names:
  [Claude](https://platform.claude.com/docs/en/manage-claude/wif-reference),
  [Codex](https://learn.chatgpt.com/docs/config-file/environment-variables), and for the token source and SPIFFE names [package].
- If any of these is set in Council's own environment, an administrator probably did it on purpose. Name the variable, never its
  value, and ask before signing in past it. This includes `ANTHROPIC_CONFIG_DIR`, below.
- `claude_cloud.rs` already removes some of the Claude list, but not the last three provider switches or the custom headers. `setup.rs::run_cmd` and the normal chat and worker
  launches remove only the folder variable. [code] So a cleaned status can say "subscription" while a worker inherits a
  key or workload identity and uses that instead. T579 should use one shared list for sign-in, status and launches. Until
  launches use it too, say that the variable is present and don't call the account ready.
- Settings can still select something else, such as Claude's `apiKeyHelper` or a managed gateway; see
  [below](#files-in-the-profile-that-undo-this). Don't edit the user's settings.
- Keep the desktop's own variables (`DISPLAY`, `WAYLAND_DISPLAY`, `XDG_RUNTIME_DIR`, `DBUS_SESSION_BUS_ADDRESS`, `BROWSER`,
  proxy and certificate settings). The CLI needs them to open the browser.

### Files in the profile that undo this

A clean environment isn't the last word. Files in the profile can set the same variables again inside the CLI, where Council's own list still looks empty:

| File | What it can do |
|---|---|
| Claude: `settings.json` in the profile, and managed settings | A value under `env` **overwrites** the one the CLI was given [doc: [`env`](https://code.claude.com/docs/en/settings-reference#env)]: keys, provider switches, `CLAUDE_CONFIG_DIR`, `ANTHROPIC_CONFIG_DIR`. `apiKeyHelper`, `forceLoginMethod` and `forceLoginGatewayUrl` choose the sign-in |
| Codex: `.env` in the profile | Would set variables when Codex starts. The review names a profile-local environment for Codex; that it is this file is our reading [unverified]. The package contains the `dotenvy` library, which loads such files [package], but the docs we read don't mention one. Which names it ignores, and whether it wins, is [unverified] too |

**When such a file makes isolation uncertain, refuse the sign-in from the button:** "This profile has its own settings that may change which account is used.
Use a new profile." A yes doesn't lift it, and Council never edits, moves or deletes the file. Check before the sign-in and again before the final status.

- **Codex:** refuse if `.env` is there at all, also as a link that leads nowhere. Never open it: it often holds keys. So a harmless one is refused too.
- **Claude:** by default, refuse if `settings.json` is there at all. That is strict: most used profiles have one, `~/.claude` included, so the button then
  mainly serves new profiles.
  - **A decision for the user:** Council could read only the *names* in that file, in memory, and refuse only for a variable from the list above, `CLAUDE_CONFIG_DIR`,
    `ANTHROPIC_CONFIG_DIR` or one of the three settings. It isn't a credential file, but values under `env` can be secret, and Council's rule about `~/.claude` is strict. Don't
    build this without the user's yes. A file that can't be read or parsed is refused in any case.
- **What this can't see:** managed settings that Anthropic's server delivers, `/etc/codex/config.toml`, and the profile's own `config.toml`. The status check with
  `configDirectory` catches some of it, not all: an `ANTHROPIC_CONFIG_DIR` in settings can still show the subscription.
- A profile that is already in use isn't stopped by this. It means "Council can't say which account this uses", so don't show it as isolated.

### Claude's shared Anthropic profiles

`CLAUDE_CONFIG_DIR` doesn't separate everything. Claude Code also reads Anthropic profiles from **one folder that all its profiles share**:
`ANTHROPIC_CONFIG_DIR`, or `~/.config/anthropic` when that isn't set. The `ant` CLI, workload identity and a Console sign-in without an API key
write there. Claude Code uses the first of these that is set [doc: [precedence](https://code.claude.com/docs/en/authentication#authentication-precedence),
[configuration directory](https://platform.claude.com/docs/en/manage-claude/wif-reference#configuration-directory)]:

| Source | Against the stored subscription |
|---|---|
| 1. The profile named by `ANTHROPIC_PROFILE` | Above, whatever its mode |
| 2. `ANTHROPIC_FEDERATION_RULE_ID` with `ANTHROPIC_ORGANIZATION_ID` | Above |
| 3. The active profile: the name in the shared folder's `active_config`, else `default` | `oidc_federation`: **above**. `user_oauth`: below, but it **takes over when the subscription's sign-in stops working** |

An API key that `/login` saved ranks above all three, unless `CI` is set. [doc] Removing variables takes care of the first two rows only. The third can
send the work of every Claude account to one other organization, and bill it there.

- **Named accounts:** set `ANTHROPIC_CONFIG_DIR` to `<CLAUDE_CONFIG_DIR>/anthropic`, the same for sign-in, status and launches. If only sign-in
  and status have it, a worker can still use the shared profile. Make that folder yourself (mode 0700), after noting whether the profile is fresh. That an
  empty one counts as "no profiles" is [unverified].
- **That second folder can be an alias too.** The profile folders may be separate while `<profile>/anthropic` is a link or mount to
  `~/.config/anthropic` or to another account's. The variable is set then, and the shared profile still wins. So before every sign-in, status and
  launch, refuse the profile if `anthropic` is a link or no folder, if `active_config`, `configs`, `credentials` or anything directly in those two is
  a link, or if it is the same as, inside or around the default folder, an inherited `ANTHROPIC_CONFIG_DIR` or another account's own one. This looks
  at names and links only, never at contents. Don't repair it: say which folder leads elsewhere.
- **Default account:** remove an inherited `ANTHROPIC_CONFIG_DIR`, as for the list above. `~/.config/anthropic` still applies, as in the user's own
  terminal. Don't change, sign out or delete what is there. If status then doesn't show the subscription, say that something else is selected.
- `authMethod` has no documented value for such a profile, so what status shows is [unverified]. Anything but `claude.ai` isn't the subscription.
- A Console sign-in without an API key signs the user out of the claude.ai sign-in stored on the machine. [doc] That is one more reason not to offer `--console`.
- Council never reads the files in either folder: `credentials/` holds tokens.

### CLAUDE_CODE_SIMPLE

A user may have this set for scripts. In that mode Claude Code uses neither the claude.ai nor the Console sign-in nor `CLAUDE_CODE_OAUTH_TOKEN`
[doc: [bare mode](https://code.claude.com/docs/en/headless#start-faster-with-bare-mode)], and it doesn't read shared profiles [doc]. For sign-in that matters twice:

- **Status isn't evidence.** A stored subscription isn't read, so it can look signed out. What status prints then is [unverified].
- **Signing in gives another kind of account.** The package says: "CLAUDE_CODE_SIMPLE, so signing in gives an Anthropic Console account, not a Claude
  account." [package] A Console sign-in without an API key also signs the user out of the claude.ai sign-in stored on the machine. [doc] So the button could
  exit 0, bill the API and have removed the subscription's sign-in.

Remove the variable for sign-in, status and launches. Limits of that:

- It protects what is stored *before* a sign-in starts. It brings nothing back: a sign-in already replaced or removed needs a new sign-in.
- Claude settings can set variables for the CLI as well. Removing it from the environment doesn't reach those, so the check after the sign-in still decides.
- A `--bare` session already running keeps its own mode and credentials. Signing in changes neither.

### What a new Codex profile still inherits

An own `CODEX_HOME` moves config, sign-in, logs and sessions [doc], but not everything:

| Source | Effect on a named account | What to do |
|---|---|---|
| `CODEX_SQLITE_HOME` | Keeps the state database, for agent jobs and resumable work, in one folder for all accounts; a relative path depends on the folder Codex starts in [doc] | Remove it for named accounts. Leave it for the default account: its earlier state is there |
| `/etc/codex/config.toml` | Applies to every `CODEX_HOME`. Can set `cli_auth_credentials_store` or `sqlite_home`, which wins over the variable [doc] | Can't be separated by environment. Report it, don't override an administrator |
| `.codex/config.toml` in the folder Codex starts in, and above it up to the project root | Read when that project is trusted. The documented list of keys it may *not* set has neither `cli_auth_credentials_store` nor `sqlite_home` [doc], so it may move the sign-in [unverified] | Start sign-in and status in one neutral folder, `/`, never in a project or the home folder |

- The home folder is the trap: `~/.codex/config.toml` is the default account's own config, but for a named account started in `~` it is a *project* config.
- The user's `~/.codex/config.toml` is **not** inherited. If it says `keyring`, a new profile stores its sign-in in a file all the same. Say where a new
  profile stores it. Don't copy the config, or the choice, silently.
- Launches start in the project and can't avoid its config. If a sign-in is saved but a worker finds none, name this as a possible cause.
- A named account that already ran with an inherited `CODEX_SQLITE_HOME` has earlier state there. Removing the variable hides that state from Council but
  deletes nothing. Don't move it. Ask before changing such an account.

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
| Subscription | Status showed none, and the email is known now | "Signed in as <email>." |
| Subscription | Same email | "The sign-in for <email> is still saved." Not proof that it is the same organization or that it still works |
| Subscription | **Another email** | "This profile is now signed in as <new>, not <old>." Never call it the earlier sign-in, not even after Cancel |
| Subscription | The email now is unknown, or the earlier email or status was. Always so for Codex's text, **on a first sign-in too** | "A sign-in is saved, but Council can't tell which account it is, or whether it still works." |
| Another method | | "This is signed in another way, not with your subscription." |
| Signed out | | "Not signed in." If it was signed in before, say that the attempt removed it. For Codex in a used profile, otherwise: "Anything saved here before may be gone." |
| Can't tell | | "The state of this sign-in is unknown." Offer Check again |

Offer the test prompt after every subscription row, and Try again after the others. When the account changed or can't be told, don't start new work
on it until the user confirms the account: Council's name for the account may no longer fit who is signed in. Running
workers in that folder are affected too. Cancel can't undo the change, and Council must not try to by signing out.
Codex's text has no email, but `account/read` does. Without it, ask after every Codex sign-in: "Which account did you use?"

**Cancel and retry.** Start the CLI in its own process group. On Cancel, on closing Council, or after a limit of about 10
minutes, send SIGTERM to the group, then SIGKILL after a few seconds, wait for it to exit, and only then check status once. Retry starts
a fresh process with the same folder, after the same question as for any used profile ([Profiles](#profiles)). Never reuse an old URL or code. For Codex, expect the profile's earlier sign-in to be gone
as soon as the command has started. For Claude, nothing promises that the old one survives. The docs only say that
since 2.1.318 a sign-in to the *same claude.ai account and organization* no longer removes the old one before saving the new one. They don't cover another account,
or stopping the command [unverified], and a Console sign-in does remove a claude.ai one. Never run `logout`, delete files or clear a folder to "reset". Claude's
logout also removes saved MCP sign-ins and plugin secrets. [doc]

**Output.** Read stdout and stderr so the CLI can't block, keep them in memory only until it exits, and never write
them to logs, the database, Remote or a bug report. They contain a sign-in URL and possibly a one-time code. Keep stdin open and
write nothing to it. Codex also writes its own `codex-login.log`. [doc] Don't read or attach it.

## Profiles

- **New account:** make a new private folder (mode 0700), such as `~/.claude-work` or `~/.codex-work`. Sign in there, then save the
  account in Council once status confirms it. `account_add` needs the folder to exist. [code] Keep the folder after a
  failure and offer it for the retry, now as a used profile: the failed attempt may have stored something.
- **Check the profile before every sign-in**, new or used, in this order:
  0. Stop if the folder, a sign-in file, Claude's `anthropic` folder or the profile's own settings leave its isolation in doubt (the checks below and
     [above](#files-in-the-profile-that-undo-this)).
  1. Note whether the profile is fresh: Council has just made the folder for this sign-in, under a name it hasn't used before, and it is empty. Look
     *before* running the CLI there, because status may write files. An existing or missing folder, `~/.codex` and `~/.claude` included, is used.
  2. Run status with the environment the sign-in will get.
  3. **Claude: stop unless `configDirectory` is this profile.** Another folder, no such field, no JSON or a timeout all stop it, signed out or not. The
     sign-in would be stored in the other profile and replace the account there, and the check afterwards would notice too late. Say: "Claude is using
     another profile, <folder>. Nothing was changed." A yes from the user doesn't lift this; the setting that points elsewhere has to go. Codex's
     status names no folder, so there only the check for shared folders below protects.
  4. **Start without a question only if the profile is fresh *and* reads as signed out.** Everything else needs an explicit **Replace**.
- **A new folder can already have a sign-in.** A keyring entry belongs to the path and can outlive the folder: Codex with `keyring`, Claude on macOS. So if
  status in a fresh folder shows any sign-in, or can't tell, ask too, or make a folder under another name.
- **"Signed out" isn't proof in a used one.** Codex filters the stored sign-in by policy before it reports it, so an
  excluded one reads as `Not logged in`, and `codex login` then clears it all the same. [review: 0.180.0 source; the docs describe
  `allowed_login_methods` and `allowed_chatgpt_workspaces`] In a fresh folder with a keyring the same could happen; a name never used before is the protection.
- **The question:** "This replaces any sign-in saved in this profile, even one Council can't see, and even if you cancel." Offer **Use a new profile** beside
  **Replace**. If status names the account, name it. For Claude end it with "and you may lose it even if you cancel", because keeping it isn't promised.
- **One folder, one account.** Before adding or signing in, compare the folder with every other account of that provider *and* the provider's
  default folder, even when the default isn't in Council. Refuse it when it is the same folder on disk, or lies inside or around one.
  To find nesting, walk up from each of the two folders to `/` and compare every folder on the way with the other one by device and inode.
  Comparing paths alone misses a bind mount. One case remains: a mount of a folder *inside* a profile, seen from elsewhere, has no
  common parent to find. Making fresh profiles directly in the home folder avoids it.
  Two accounts on one folder look separate, but a sign-in to either replaces or removes both. `account_add` and `Store::add_account` compare
  only the text, so a link, `/home` against `/var/home`, or a link to `~/.codex` gets through today. [code]
- **Separate folders can still share the sign-in file.** `.credentials.json` or `.claude.json` (Claude) or `auth.json` (Codex) can be a link, a second name (hard
  link) or a mount of another profile's. The folders don't clash then, status looks right, and a sign-in to one changes or removes the other's. Refuse the
  profile if any of these is true for one of its files:
  - it isn't a plain file (a link counts, also one that leads nowhere), or it has more than one name on the disk (link count above 1);
  - it is the same file, by device and inode, as the one of that name in any other profile of the provider, the default included;
  - Council can't look at it. A missing file is fine.

  **Metadata only:** `lstat` and `stat`, never open, read, copy or hash these files. Two files with equal content can't be found this way, and needn't be: they are separate.
  Check before the sign-in, after it and before a launch, because a CLI may replace the file or write through the link. Don't separate them for the user.
- **Never set `CLAUDE_CONFIG_DIR` to a link to `~/.claude`.** `configDirectory` then resolves to the right folder, but the CLI looks for
  `.claude.json` in another place than for the default account. [noted] Status can't show this, so the check above has to.
- Resolve the folder when the sign-in starts and again before the final check. If it leads elsewhere now, the result is "can't tell".
- **Codex account that already works:** `codex login` in 0.180.0 can revoke and clear the existing sign-in before the browser step
  succeeds. [review; the package has the matching message `failed to clear existing auth before login`] Cancelling, closing the tab
  or a network fault then leaves the profile signed out, and revoking can't be undone by restoring a file. Running workers and
  the user's own terminal lose it too. So:
  - Offer **Add another account** in a new folder, not **Sign in again**. The old profile stays as it is until the new one is confirmed.
  - Signing in to the same folder always needs the yes above, also when it reads as signed out or a prompt was refused. Refuse while its
    workers are running.
  - Don't silently point an existing Council account at the new folder. Codex keeps its sessions and settings in the old one [doc], so
    chats couldn't be resumed. Let the user pick the new account for new work and remove the old one.
- **Claude account that already works:** signing in again replaces the profile's sign-in when it succeeds, for workers and the user's
  terminal as well. Ask first, and use a new folder for a *different* account.
- **Claude on Linux** stores the sign-in in the profile folder, so folders are separate. On macOS it uses the Keychain with
  one entry per folder (whether links are resolved first is [unverified]; passing only the resolved path makes it not matter), or a file in the folder if the Keychain refuses. [doc] One exception: a Console sign-in without an API key is
  stored outside the folder; see [Claude's shared Anthropic profiles](#claudes-shared-anthropic-profiles).
- **Codex** stores to `CODEX_HOME/auth.json` by default. `cli_auth_credentials_store` can choose `keyring`, `auto` or
  `ephemeral`. [doc: [sample config](https://learn.chatgpt.com/docs/config-file/config-sample)] Three consequences:
  - With `ephemeral`, a finished `codex login` leaves nothing for the next process.
  - With `keyring`, each `CODEX_HOME` has an entry of its own, named after that folder's path, so two folders don't overwrite each other.
    [review; the package has the matching `Codex Auth` service and `cli|` prefix] Links in the path are resolved first [review], so an alias is
    the same entry: signing in through it replaces or removes the first account's, though the alias looks like a new folder. A bind mount is another path to the
    same folder and can have an entry of its own. So store the resolved path once and pass only that. A folder that is moved or renamed loses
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
  don't start the sign-in from the button. If nothing opens, see [When the browser step fails](#when-the-browser-step-fails).
- **Terminal window:** the fallback runs on the host and re-enters the box. Only after the check passes, call `host-spawn` itself, which has no
  installer. As an argument list, with no shell string:

```text
host-spawn --no-pty <host terminal> <its "run this" option>
  distrobox enter <box> -- env -u ANTHROPIC_API_KEY ... CLAUDE_CONFIG_DIR=/home/user/.claude-work
  ANTHROPIC_CONFIG_DIR=/home/user/.claude-work/anthropic <claude> auth login
```

  `distrobox-host-exec` first points `XDG_RUNTIME_DIR` and `DBUS_SESSION_BUS_ADDRESS` at the same paths under `/run/host` [package]; do the
  same for this one process. For the default account use `env -u CLAUDE_CONFIG_DIR -u ANTHROPIC_CONFIG_DIR`. `<box>` is `CONTAINER_ID`, and `<claude>` is the path
  Council already found. Which terminal the user has, and its option, must be detected. [unverified] The terminal process may return
  before the CLI does, so its exit code means nothing; see [The terminal window stays pending](#the-terminal-window-stays-pending). If no terminal is found, show
  the command to copy as the last resort, with the same rules.
- **Existing gap, outside this task:** `remote/tailscale.rs` and `remote/cloudflare.rs` call `distrobox-host-exec` without a terminal and
  without this check. [code] They could trigger the installation today.

### The Codex callback port

Codex receives the browser on `localhost:1455` [doc], or on **1457** when another program holds that. Its output names the one it took; don't assume
1455. The whole computer shares these ports, and the box shares them with the host. Council's own "one at a time" doesn't cover a `codex login` in a
terminal, the ChatGPT app or an editor extension. What 0.180.0 does [package, from the compiled code of its login server, not run]:

1. It tries 1455 ten times, 0.2 s apart. After the first refusal it asks the holder once to stop (`GET /cancel`). Another waiting Codex sign-in
   should end then (`Login cancelled`) [unverified]; any other program keeps the port.
2. If 1455 stays taken, it tries 1457 in the same way, but **asks nobody to stop there**.
3. If that is taken too, it fails with `Port 127.0.0.1:1457 is already in use`, about four seconds after the start. Only "already in use" leads to 1457;
   any other error on 1455 ends the attempt.

| 1455 | 1457 | What `codex login` does |
|---|---|---|
| Free | Any | Uses 1455 |
| Another Codex sign-in | Any | Ends that one and uses 1455 |
| Another program | Free | Uses 1457 after about two seconds, and works as usual |
| Another program | Another program, **or another Codex sign-in** | Fails. The one on 1457 goes on. This profile's sign-in may already have been cleared |

- **Look before starting.** See whether anything listens on the two ports on `127.0.0.1`. Don't send it a request, and never stop the program that holds it.
  - Only 1455 taken: this is no failure. Council can't tell who holds it, so ask: "Another Codex sign-in may be open. Continuing may end it." Offer
    Continue and Cancel.
  - Both taken: don't start. "Two programs are using the ports Codex needs. Close one and try again", or offer the device code, which needs no port.
- **Someone else's sign-in can end Council's** while Council's is on 1455. The check can't prevent that. The process then fails although nobody pressed
  Cancel. Treat it as a failure, not as a cancel, and check status as usual. The profile may be signed out now.
- **After Cancel, wait until the process is gone** before allowing another sign-in, also of another profile. Tell the user to close the old browser
  tab: if they finish it later, it reaches whichever sign-in holds that port by then. It should be refused there [unverified], but it can confuse.
- Don't retry by itself. Two programs that both retry would keep ending each other's sign-ins.
- Claude's documented flow names no fixed port, so a Claude and a Codex sign-in aren't known to compete. One at a time is still simpler to follow.

### When the browser step fails

Two different faults look alike to the user and need different help:

| | No browser opened | The page opened, but can't reach `localhost` |
|---|---|---|
| What the user sees | Nothing happens | The browser shows a connection error after signing in |
| What the CLI says | Nothing about it; it keeps waiting | Nothing about it; it keeps waiting |
| Is the callback working? | Yes | No, for instance in a box with its own network, or with the browser on another computer |
| Codex | Terminal window with plain `codex login`; open the printed URL in a browser on this computer | Terminal window with `codex login --device-auth`. Opening the URL again or by hand can't help |
| Claude | Terminal window; open the printed URL | Terminal window; open the printed URL and paste the code [doc] |

- **Council can't detect either from the output, so it has to ask.** `codex login` prints `If your browser did not open, navigate to this URL to
  authenticate:` *every* time, so that line is no sign of a failure. The package does contain `Browser launch failed; open the URL above manually.`, but only
  the sign-in to other model providers uses it, never `codex login`. [package] Don't look for either text, and don't take silence for success. What Claude prints is [unverified].
- While waiting, show three choices: **No page opened**, **The page couldn't connect back** and **Cancel**. Don't choose for the user after a delay: a slow sign-in looks
  the same.
- For the first two, stop the waiting process and check status, then start the other command. That is a new sign-in to a used profile, so the
  question in [Profiles](#profiles) applies. `--device-auth` also clears the old sign-in first. [review]
- Device codes must be turned on in ChatGPT first. [doc] If they aren't, Codex says so and the user has to change that setting or ask their administrator.
- In a box known to have its own network, offer the device code straight away.

### The terminal window stays pending

With the manual way for Claude, the page opening is the *start*. The user still signs in there, copies the code, and pastes it into the terminal at
`Paste code here if prompted`. [doc] Until then nothing is saved, but an earlier sign-in in that profile reads as "subscription" the whole time.

- **Pending is the state from the moment the window opens.** Say: "Finish signing in on the page. If it shows a code, paste it into the terminal window, not here. Then come
  back." Show **I've finished** and **Cancel**.
- **None of these ends it:** the page or the window opening, the terminal program returning (even with exit 0), time passing, or a status that shows a subscription.
  Don't check status by itself while pending.
- **I've finished** is the user saying that Claude Code reported success. Only then check status once, and accept it only if something is new compared with the snapshot from before:

| Status after **I've finished** | Result |
|---|---|
| Subscription, and before there was none, or the email differs, or `loginExpiresAt` differs | "Sign-in saved", with the email. Without an email, ask which account it is first |
| Subscription, but nothing differs, or the state before is unknown | **Still pending:** "Council can't see a new sign-in yet. The earlier one may still be showing." Offer Check again |
| Signed out, or can't tell | Still pending, same offer. If it was signed in before, say that this sign-in is gone |
| Another method | "This is signed in another way, not with your subscription." |

- `loginExpiresAt` needs 2.1.318. [doc] That a new sign-in moves it, and nothing else does, is [unverified]; the docs say use doesn't extend it. Without it, signing in again to the *same* account
  can't be confirmed by status. Leave it pending and let the user choose the test prompt or Cancel. Never turn it into success by itself.
- Closing the window or **Cancel** ends in "Cancelled" and the table in [After the process ends](#after-the-process-ends), never in success. A new account is
  added to Council only after "Sign-in saved".
- Council never asks for the code, and never reads it from the terminal or the clipboard.
- Codex in a terminal window follows the same rule. Its status has neither an email nor a date, so if a sign-in showed before, it can't confirm a new one.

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
  cancel, a browser that didn't open, an unreachable callback, a code that the user still has to paste (`needs_code`), a device code, and a hanging status, with a separate state for each profile. All `codex`
  symlinks in one folder share the two callback ports: a second sign-in ends one that waits on 1455, but not on 1457, and `callback_busy` lists ports
  that another program holds. `redirect` makes `claude` use another profile than it was given, `keyring/` keeps sign-ins by resolved path outside the
  profile, `fake-store` and `fake-trusted` stand for Codex's config layers, `CLAUDE_CODE_SIMPLE` turns a sign-in into a Console one, a synthetic `settings.json` or `.env` in
  the profile sets variables again, and
  `fake-active-profile` in the shared Anthropic folder stands for an active Anthropic profile. `policy_hides` makes a stored Codex sign-in read as signed out. Any listed credential variable hides a stored subscription, so a forgotten one
  shows; for most of them that is a safety choice of the fake, not known behaviour.
  As `codex` it clears the profile's sign-in as soon as a sign-in starts, like 0.180.0. As `claude` it keeps it until a new one is stored.
  The default folder may be missing, as on first use, and is made by the first sign-in; a folder named in `CODEX_HOME` must exist. Unsupported
  arguments exit 64 and change nothing. Each call records the names of all listed credential variables it was given, never their values, so a T579
  test can require that list to be empty. It also records the Anthropic folder of `claude` and the SQLite folder of `codex`.
- `scripts/proof_tests/test_account_fakes.py` checks both and holds small reference versions of the rules: `classify` (status), `clashes`
  (folders), `shares_anthropic` (Claude's second folder),
  `shares_sign_in` (sign-in files, by metadata), `local_overrides` (the profile's own settings), `manual_state` (the terminal window), `preflight` (stop, ask or start), `child_env` (the environment) and `holds` (what changed). It runs with the proof.

```python
(tmp / "claude").symlink_to(FAKES / "fake_account_cli.py")
(tmp / "login").write_text("denied")   # the next sign-in fails
# run with HOME=tmp, claude_path = tmp/"claude"
```

They test Council's handling. They are no evidence of how the real CLIs behave.

## Still to verify

Only the user can settle most of these, with their own real sign-in on their computer. Until then, keep the terminal fallback in the first version.

| # | Question | If the answer is no |
|---|---|---|
| 1 | Does each sign-in command work with piped output, without a terminal? Claude's docs say it reads the code from standard input, but don't promise this. | Give it a pseudo-terminal, as `claude_cloud.rs` does, or always use the terminal window |
| 2 | Does the CLI open the host's browser from the user's box, and does the callback return? | Terminal window |
| 3 | Which host terminal is there, and how is it given a command? | Show the command to copy |
| 4 | Does stopping `claude auth login` leave the earlier sign-in intact? (`codex login` doesn't.) | Treat Claude like Codex: a new folder for any account that works |
| 5 | With `keyring` set, do Codex chat seats, which ignore the user's settings, find the sign-in? | Say that Council needs Codex's default file storage |
| 6 | Does a second Codex sign-in really end the first one, and is a late browser tab refused? | The check before starting is still right; drop the hint about closing the tab |
| 7 | Does Codex make a missing default `~/.codex` itself on first use? Its docs only require a folder named in `CODEX_HOME` to exist. | Make the default folder before starting |
| 8 | Does Claude Code treat an empty `ANTHROPIC_CONFIG_DIR` as "no profiles", and what does status show for a shared profile? | Keep treating any other method as "not your subscription" |
| 9 | Does Codex let a trusted project's config choose `cli_auth_credentials_store`? | The neutral start folder is still right; drop the hint for workers |
| 10 | Does Codex load `.env` from `CODEX_HOME`, and which names does it accept? | Drop the refusal for that file |
| 11 | Does a new Claude sign-in to the same account always change `loginExpiresAt`? | Same-account sign-ins in a terminal window stay unconfirmed |
