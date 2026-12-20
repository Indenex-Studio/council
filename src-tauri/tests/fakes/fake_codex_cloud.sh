#!/bin/sh
# A stand-in for `codex exec --cloud --json` / `codex exec resume --cloud --json <id> <msg>`, for tests.
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
esac
echo "$*" >> calls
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
  conflict-new|conflict-resume)
    if [ "$msg" = conflict-resume ]; then
      [ "$2" = resume ] && [ "$id" = cloud-thread-1 ] || exit 2
    else
      printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}'
    fi
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-2"}' '{"type":"turn.completed","usage":{}}'
    exit 0;;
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
