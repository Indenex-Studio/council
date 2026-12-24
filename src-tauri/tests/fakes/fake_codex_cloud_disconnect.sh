#!/bin/sh
# A stand-in for `codex exec resume --cloud --json <id> <msg>` whose stream is lost in one known
# way per message. Every diagnostic carries text that must never reach Council's records.
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
esac
msg=""; for a in "$@"; do msg="$a"; done
secret='token=fixture-secret /home/fixture/.codex/auth.json'
bound() {
  printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}'
}
progress() {
  printf '%s\n' '{"type":"item.completed","item":{"id":"p1","type":"agent_message","text":"Real progress"}}'
}
case "$msg" in
  d498-stream-error)
    bound
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    exit 1;;
  d498-stderr-stream)
    bound
    echo "Error: app-server stream disconnected: $secret" >&2
    exit 1;;
  d498-eof)
    bound; progress
    echo "warning: $secret" >&2
    exit 0;;
  d498-exit)
    bound
    echo "fatal: $secret" >&2
    exit 3;;
  d498-signal)
    bound
    kill -KILL $$;;
  d498-malformed)
    bound
    printf '%s\n' '{"type":"item.completed","item":{"text":"'"$secret"
    exit 0;;
  d498-typeless)
    bound
    printf '%s\n' '{"note":"'"$secret"'"}'
    exit 0;;
  d498-unbound)
    printf '%s\n' '{"type":"turn.started"}' \
      '{"type":"item.completed","item":{"id":"u1","type":"agent_message","text":"'"$secret"'"}}'
    exit 0;;
  d498-read)
    bound
    printf '\377%s\n' "$secret"
    exit 0;;
  d498-late)
    # The CLI reports a lost stream, then delivers the result after all.
    bound
    printf '%s\n' '{"type":"error","message":"connection reset: '"$secret"'"}'
    sleep 0.3
    printf '%s\n' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Late answer"}}' \
      '{"type":"turn.completed"}'
    exit 0;;
  d498-failed)
    bound
    printf '%s\n' '{"type":"turn.failed","error":{"message":"Usage limit reached. '"$secret"'"}}'
    exit 1;;
  d498-busy*)
    if [ ! -f ready ]; then
      echo "Error: remote thread already has an active turn" >&2
      exit 1
    fi
    bound
    exec sleep 30;;
  d498-hold)
    bound; progress
    exec sleep 30;;
esac
bound
printf '%s\n' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Done"}}' '{"type":"turn.completed"}'
