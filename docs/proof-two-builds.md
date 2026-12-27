# The Rust check and the headless check, compared

The headless check repeats, by name, 1181 of the tests the Rust check runs. This is the comparison of the
two, and why `scripts/proof.py` still runs both whole. Measured on `main` at
`6de0dffee9a9478b9aa01b8787ce5d9315952998` and again at `dfc629dd8b6c1584ad9ff7a7c1c3e370801c1679`, whose
numbers these are, in one Claude cloud container (Ubuntu 24.04.5, rustc 1.100.1, 4 cores). The second `main`
adds one test to both libraries (`projects::worker::worker_tests::codex_chats_rest_on_a_built_in_profile`)
and changes nothing else below. A same name alone was not taken as proof of anything.

## What each check runs

| Program | Command (in `src-tauri`) | Listed | Run | Ignored |
|---|---|---|---|---|
| App library | `cargo test --locked --lib` | 1208 | 1195 | 13 |
| Coordinator and workers | `cargo test --locked --test integration` | 2 | 1 | 1 |
| Devices | `cargo test --locked --test devices` | 1 | 1 | 0 |
| Headless library | `cargo test --manifest-path target/core/Cargo.toml --lib` | 1201 | 1190 | 11 |

No filter in any of them. The headless crate links `tests/` too, but the proof never runs its
`integration` or `devices` there, and no name in those two programs occurs anywhere else. So the only
overlap is between the two libraries:

| | Names | Run | Ignored |
|---|---|---|---|
| In both libraries | 1192 | 1181 | 11 |
| App library only | 16 | 14 | 2 |
| Headless library only | 9 | 9 | 0 |

A name in both is the same test: the headless `lib.rs` takes each module with `#[path="../../src/…"]`
under the module's own name, so the same fully qualified name is the same item in the same file.

App library only (modules the headless build leaves out: `commands`, `dbguard`, `remote`, `voice`, and
the crate root):

```
commands::import_tests::parses_codex_list
commands::real_tools::real_tools                          (ignored)
commands::tests::base64_round_trip
commands::tests::generic_controls_cannot_address_project_seats
commands::upload_tests::decodes_headers
dbguard::tests::a_deleted_log_is_reported_once_and_again_only_when_replaced
dbguard::tests::in_use_says_what_to_do
log_tests::a_log_line_without_a_reader_ends_nothing
remote::tailscale::tests::parses_status_and_serve
remote::tests::cloudflare_requests_need_access
remote::tests::generated_dispatch_is_current
remote::tests::hosts
remote::tests::keys_and_cookies
remote::tests::pairing_codes_are_single_use
voice::tests::cleans_whisper_noise
voice::tests::transcribes_a_tone_as_nothing_much          (ignored)
```

Headless library only (the command handler bodies, compiled against a stand-in for the window):

```
orchestration_commands::command_roundtrip
orchestration_commands::subscription_destination_roundtrip
orchestration_commands::t197_followup::capability_sources
orchestration_commands::t197_followup::expired_queue
orchestration_commands::t197_followup::picker_defaults_and_visual_quality_match_preparation
orchestration_commands::t197_followup::revoke_during_registration
orchestration_commands::t197_followup::revoked_queue
orchestration_commands::t197_followup::stale_prepared_route
orchestration_commands::t197_followup::valid_queue
```

Ignored in both (real accounts or installed data; the proof runs them in neither):

```
chats::tests::real_chat
chats::tests::real_codex_usage
github::board::real::real_board
github::fake_gh_tests::real_read_views
orchestration::policy::tests::routing_overhead
projects::real::real_cloud
projects::real::real_web
projects::real::real_workers
setup::tests::real_setup_check
store::migrate_real_copy::migrates_a_copy_of_an_installed_database
store::settings_real_copy::loads_a_copy_of_installed_settings
```

## How the two builds differ

- **Conditional code.** The crate has no Cargo features and no `cfg(feature)`. `cfg(test)` and
  `cfg!(test)` hold in both. Nothing else in the shared files is conditional except `target_os`.
- **Dependencies.** The headless manifest is the app's without `tauri*`, `webkit*`, `whisper*` and `gtk`,
  plus `http` and `url`, with the same `Cargo.lock`. For `x86_64-unknown-linux-gnu`, following normal and
  dev dependencies (the command is under "Repeating it"), the app's library has 313 packages and the
  headless one 112, each of them among the 313 at the same version. 18 of the 112 are built with a set of
  features in the headless build that no copy of them in the app's build has; for each of the 18 the app's
  build has a copy with those features and more (pulled in by Tauri): `bitflags futures-task futures-util
  hyper hyper-util icu_properties once_cell proc-macro2 serde serde_json slab smallvec sync_wrapper tokio
  tokio-util tower url uuid`. So every shared test runs against two different builds of those 18 crates,
  and only the app's is what ships.
- **Stand-ins.** In the headless build `tauri` is the crate itself: `tauri::http` and `tauri::Url` are the
  same `http` and `url` crates Tauri re-exports. The rest are stand-ins: `AppHandle` and `Emitter::emit`
  (does nothing), `remote::publish` (does nothing; the real one sends to paired devices when one listens),
  `async_runtime::spawn` and `spawn_blocking` (Tokio's, on the test's own runtime instead of Tauri's) and
  `async_runtime::block_on`. The shared files use them in nine places: `backup.rs` (1), `chats.rs` (3, all in `tauri_sink`), `knowledge.rs` (3),
  `parking.rs` (1), `projects/coordinator.rs` (1).
- **Mocks.** The tests bring their own stand-in CLIs and `gh`; those are the same files in both builds.
- **Other.** The headless crate root lacks the app's `eprintln!` replacement, which only changes where a
  log line goes when nobody reads it. `CARGO_MANIFEST_DIR` is `target/core`, with `tests` and `../docs`
  linked back to the same files.

So a shared test runs different code where it reaches one of those nine places, and different builds of 18
crates everywhere.

## Which shared tests reach a stand-in

Each of the 1190 headless tests was run alone (`<test binary> --exact <name>`, one process per test) in a
copy of the generated crate whose stand-ins append their name to a file. All passed. Done twice at
`6de0dff` and once at `dfc629d`, with the same result: 11 tests reach a stand-in, 3 of them headless-only.

| Shared test | Reaches |
|---|---|
| `chats::tests::ask_then_group_with_fake_clis` | `spawn` |
| `chats::tests::concurrent_desktop_remote_ask_retry_uses_exact_prompt` | `spawn` |
| `chats::tests::delivers_exact_image_bytes_on_ask_retry_and_group_round` | `spawn` |
| `chats::tests::project_group_chat_from_the_project_chat` | `spawn` |
| `chats::tests::usage_limit_stops_the_group_and_marks_the_account` | `spawn` |
| `projects::coordinator::tests::a_turn_that_lost_its_connection_goes_on_until_it_is_back` | `spawn` |
| `mcp::tools::github_tool_tests::coordinator_github_changes_need_the_users_ok` | `remote::publish` |
| `projects::tests::cloud_launch_tests::finished_cloud_work_that_cant_push_reaches_github_from_its_patch` | `remote::publish` |

No test reaches `spawn_blocking`, `block_on` or `emit` except through the headless-only tests. The other
1173 shared tests ran the same source against the same dependency versions without touching a stand-in.

## Why both still run whole

Running each repeated test once was tried (commit `2f095a9` on the branch of this change): the headless
check ran its 9 own tests and the modules of the eight above, 53 tests, and left the other 1136 (at `6de0dff`) to the Rust
check when that had passed them by name in the same run. With everything built, the headless check took 14 s
instead of 220 s. It was taken out again, because it is not shown to be safe:

- **A trace is not a proof.** The table says what those tests reached in two runs of this commit. A new
  test, or an old one whose helper starts to call `notify_desktop`, `parking::trigger` or one of the other
  seven places, reaches a stand-in without any of those nine lines changing, and looks like every other
  shared name. Nothing short of running it headless, or a call graph of the crate, shows which kind it is.
  Pinning the whole source tree that was traced would be sound, but stops applying with the first change
  to any Rust file.
- **The builds differ everywhere, not only at the stand-ins.** The 18 crates above are built with
  different features. Cargo features are meant to only add, but that is a convention, not something
  measured here, and the stand-ins can't be given Tauri's features without changing the headless build.
- **Two runs do find things one doesn't.** Two tests failed now and then in the proofs run for this
  comparison, always in one build while passing in the other in the same run:
  `projects::autopilot_failure_tests::a_worker_that_is_about_to_go_on_gets_no_second_message` five times
  in the first nine proofs (twice in the app's build on unchanged `main`, three times headless), and
  `projects::tests::cloud_autopilot_tests::a_review_whose_answers_are_lost_too_is_replaced_by_claude` once,
  in the app's build. Neither reaches a stand-in, so that is the tests' own timing. Run once, such a test
  gets half the tries.

So no test is known to be redundant, and the proof runs both suites whole.

## What the proof checks about the lists

Both suites still run with no filter. In addition, for each of the four Rust test programs `scripts/proof.py`
now compares what ran with what was compiled:

- The program is asked to record each test it runs (`--logfile`, libtest's own record) and afterwards to
  list its tests and its ignored tests (`--list`). The tests recorded as passed must be exactly the listed
  ones less the ignored ones, and the counts in its closing line must be those. The names are not read from
  what the program prints, because tests write into those lines (`... ["review"]ok` was seen in a real run).
- The headless program must have run as many `orchestration_commands::` tests as its source has: the
  `#[test]` and `#[tokio::test]` in `src/orchestration/handler_tests.rs` and in
  `scripts/orchestration-offline.py`, nine today. A generated crate that lost some of them lists and runs
  fewer tests and still says `0 filtered out`.

The script tests (`OneLibraryTwoBuilds`) hold each of these with a program that breaks it, and fail if
either suite is given a filter or if what passed in the Rust check starts to decide what runs headless.

## Repeating it

In a container after `python3 scripts/proof.py --setup` and one proof run (so both libraries are built),
in `src-tauri`:

```bash
cargo test --locked --lib -- --list --format terse | sed 's/: test$//' | sort > app.names
cargo test --locked --lib -- --list --ignored --format terse | sed 's/: test$//' | sort > app.ignored
cargo test --manifest-path target/core/Cargo.toml --lib -- --list --format terse | sed 's/: test$//' | sort > headless.names
cargo test --manifest-path target/core/Cargo.toml --lib -- --list --ignored --format terse | sed 's/: test$//' | sort > headless.ignored
comm -12 app.names headless.names | wc -l   # 1192
comm -23 app.names headless.names           # the 16
comm -13 app.names headless.names           # the 9
```

Dependencies (package, version and features of everything the library and its tests link, for this target,
without build scripts' own dependencies):

```bash
T=x86_64-unknown-linux-gnu
tree() { cargo tree "$@" --target $T -e normal,dev --prefix none -f '{p} {f}' | sed 's/ (.*)//' | sort -u; }
tree --locked > app.deps
tree --manifest-path target/core/Cargo.toml > headless.deps
cut -d' ' -f1,2 app.deps | sort -u | wc -l                                           # 313
cut -d' ' -f1,2 headless.deps | sort -u | wc -l                                      # 112
comm -13 <(cut -d' ' -f1,2 app.deps | sort -u) <(cut -d' ' -f1,2 headless.deps | sort -u) | wc -l   # 0
comm -13 app.deps headless.deps | cut -d' ' -f1                                      # the 18
```

Stand-ins: copy `target/core/{Cargo.toml,Cargo.lock,lib.rs}` to `target/core-trace`, link `tests` as in
`target/core`, and in the copy's `lib.rs` make `emit`, `publish`, `spawn`, `spawn_blocking` and `block_on`
first append their name to the file named by an environment variable. Build it with
`cargo test --manifest-path target/core-trace/Cargo.toml --lib --no-run`, then run the test binary once per
name from `headless.names` with `--exact`, from `target/core-trace`, with a fresh file each time.
