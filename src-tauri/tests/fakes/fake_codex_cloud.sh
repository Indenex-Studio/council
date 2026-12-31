#!/bin/sh
# A stand-in for `codex exec --cloud --json` / `codex exec resume --cloud --json <id> <msg>`, for tests.
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
esac
echo "$*" >> calls
# As codex-cli 0.178.0 does: a follow-up can't choose the environment.
case "$*" in
  "exec resume "*" --env "*) echo "Error: Cloud resume uses the thread's saved environment and model" >&2; exit 1;;
esac
msg=""; for a in "$@"; do msg="$a"; done
case " $* " in *" resume "*) id=$(for a in "$@"; do echo "$a"; done | grep -m1 '^cloud-thread-');; *) id="cloud-thread-1";; esac
case "$msg" in
  t242-failure)
    # A definite failure before turn.started vetoes even an explicit busy
    # diagnostic on stderr. Later terminal frames must not replace it.
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","retryable":true,"message":"Bearer fixture-secret","details":{"token":"fixture-secret"}}}' \
      '{"type":"turn.failed","error":{"code":"interrupted"}}' '{"type":"turn.completed"}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t242-ambiguous)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    echo "transport error: fixture-secret" >&2
    exit 1;;
  t273-error-failed)
    # Codex reports a server error, then ends the turn with the same cause.
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}' \
      '{"type":"error","message":"Usage limit reached. token=fixture-secret"}' \
      '{"type":"turn.failed","error":{"message":"Usage limit reached. token=fixture-secret"}}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t273-warning-failed)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"item.completed","item":{"id":"w1","type":"error","message":"Deprecated setting: fixture-secret"}}' \
      '{"type":"turn.failed","error":{"message":"Usage limit reached. token=fixture-secret"}}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t273-error-busy)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"error","message":"fixture-secret"}' \
      '{"type":"turn.failed","error":{"message":"remote thread already has an active turn"}}'
    exit 1;;
  t273-warning-busy)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"item.completed","item":{"id":"w1","type":"error","message":"fixture-secret"}}' \
      '{"type":"turn.failed","error":{"message":"remote thread already has an active turn"}}'
    exit 1;;
  t273-busy-failed)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"error","message":"remote thread already has an active turn"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    exit 1;;
  t273-error-transport)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}' \
      '{"type":"error","message":"fixture-secret"}' '{"type":"error","message":"stream disconnected: fixture-secret"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    exit 1;;
  t273-warning-transport)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"item.completed","item":{"id":"w1","type":"error","message":"Reconnecting: fixture-secret"}}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    exit 1;;
  t273-error-only)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}' \
      '{"type":"error","message":"Usage limit reached. token=fixture-secret"}'
    exit 1;;
  t273-unbound-failed)
    printf '%s\n' '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}' \
      '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    exit 1;;
  t273-unreadable-failed)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.sta' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}'
    exit 1;;
  t273-stop|t273-cleanup)
    # The launcher and its child both ignore SIGTERM.
    trap '' TERM
    sleep 30 >/dev/null 2>&1 &
    echo $! > descendant
    [ "$msg" = t273-stop ] || id="wrong-task"
    echo '{"type":"thread.started","thread_id":"'"$id"'"}'
    wait
    exit 1;;
  t323-tool-failed)
    # A failed tool result is the only evidence before the turn fails.
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"item.completed","item":{"id":"c1","type":"command_execution","command":"false","aggregated_output":"","exit_code":1,"status":"failed"}}' \
      '{"type":"turn.failed","error":{"message":"Usage limit reached. token=fixture-secret"}}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t323-held-done)
    # The launcher exits. Its child ignores SIGTERM and keeps stdout and
    # stderr open. Frames after the completion contradict it.
    trap '' TERM
    sleep 30 &
    echo $! > descendant
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.completed"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"fixture-secret"}}' \
      '{"type":"error","message":"stream disconnected"}' '{"type":"turn.completed"}'
    exit 0;;
  stopped-at-done)
    # The result is out before the test, which waits for the file, stops the worker.
    sleep 30 &
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.completed"}'
    echo $! > descendant
    exit 0;;
  stopped-with-result|stopped-with-conflict|stopped-while-writing|stopped-after-result|stopped-as-it-exits)
    # What follows the start is written only once the test holds Council still.
    echo '{"type":"thread.started","thread_id":"cloud-thread-1"}'
    if [ "$msg" = stopped-as-it-exits ]; then
      # It holds none of the launcher's output open.
      sleep 30 >/dev/null 2>&1 &
      echo $! > descendant
    fi
    echo $$ > started
    # After the file, so the test knows the earliest time Council can have read it.
    [ "$msg" != stopped-after-result ] || echo '{"type":"turn.completed"}'
    while [ ! -e go ]; do sleep 0.01; done
    case "$msg" in
      *-after-result) echo '{"type":"turn.completed","thread_id":"wrong-task"}';;
      *-with-result) echo '{"type":"turn.completed"}';;
      *-exits) echo '{"type":"turn.completed"}'; echo > written; exit 0;;
      *-conflict) printf '%s\n' '{"type":"turn.completed"}' '{"type":"turn.completed","thread_id":"wrong-task"}';;
      *) while :; do echo '{"type":"turn.started"}'; echo > written; done;;
    esac
    echo > written
    # Alive when it is stopped, as a launcher that is still tidying up.
    exec sleep 30;;
  t228-unbound)
    printf '%s\n' '{"type":"turn.started"}' '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Unbound answer"}}' '{"type":"turn.completed"}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t228-outage)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"error","message":"transport error"}'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t228-unreadable)
    printf '\377\n'
    echo "Error: remote thread already has an active turn" >&2
    exit 1;;
  t228-late)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}' '{"type":"error","message":"connection reset"}'
    for n in 1 2; do
      printf '%s\n' '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Late answer"}}'
    done
    echo '{"type":"turn.completed"}'
    exit 0;;
  t228-duplicate)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}' '{"type":"turn.started"}' '{"type":"turn.failed","error":{"message":"failed"}}'
    exit 1;;
  t228-conflict)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.completed","thread_id":"wrong-task"}'
    exit 0;;
  t263-hold)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.completed"}'
    exec sleep 60;; # finished, but stdout never closes
  t263-late-conflict)
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.completed"}' '{"type":"thread.started","thread_id":"wrong-task"}'
    exec sleep 60;;
  conflict-new|conflict-resume)
    if [ "$msg" = conflict-resume ]; then
      [ "$2" = resume ] && [ "$id" = cloud-thread-1 ] || exit 2
    else
      printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}'
    fi
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-2"}' '{"type":"turn.completed","usage":{}}'
    exit 0;;
esac
case "$msg" in
  refused-always*|refused-once*)
    # Codex refuses a new task at its concurrent-task limit: nothing on stdout at all.
    if [ "${msg#refused-always}" != "$msg" ] || [ ! -f refused-seen ]; then
      touch refused-seen
      echo "Error: too many concurrent cloud tasks for this account (limit 30). token=fixture-secret" >&2
      exit 1
    fi;;
esac
first=$(printf '%s' "$msg" | head -n1 | cut -c1-80)
case "$msg" in
  busy-once*) if [ ! -f accepted ]; then touch accepted; echo "Error: remote thread already has an active turn" >&2; exit 1; fi;;
  always-busy*) if [ ! -f ready ]; then echo "Error: remote thread already has an active turn" >&2; exit 1; fi;;
  mismatch*) id="wrong-task";;
  transport*) echo "secret-detail: no active turn" >&2; exit 1;;
esac
echo '{"type":"thread.started","thread_id":"'"$id"'"}'
echo '{"type":"turn.started"}'
case "$msg" in *drop-me*)
  for n in 1 2; do
    echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"First progress"}}'
  done
  echo '{"type":"error","message":"secret-detail"}'
  echo "Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect." >&2; exit 1;;
esac
echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Cloud says: '"$(printf '%s' "$first" | tr -d '"\\')"'"}}'
echo '{"type":"turn.completed","usage":{}}'
