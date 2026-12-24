#!/bin/sh
# Test stand-in for `codex exec resume --cloud --json <task> <message>`. It contacts nothing.
# It answers for whichever task it is asked to resume, and appends one line per real invocation
# to `calls` in its working folder, so a test can prove that nothing else was sent.
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
esac
task=""; msg=""
for a in "$@"; do task="$msg"; msg="$a"; done
echo "$task $msg" >> calls
bound() {
  printf '%s\n' '{"type":"thread.started","thread_id":"'"$task"'"}' '{"type":"turn.started"}'
}
case "$msg" in
  c503-lost-eof)
    # Acknowledged and started, then the stream closes with no result.
    bound
    exit 0;;
  c503-late)
    # The CLI reports a lost stream. Much later the same stream delivers the result after all:
    # once the test creates `gate`, with the final message taken from `answer.json` (a JSON string).
    bound
    printf '%s\n' '{"type":"error","message":"stream disconnected: fixture"}'
    n=0
    while [ ! -f gate ] && [ "$n" -lt 600 ]; do sleep 0.1; n=$((n + 1)); done
    [ -f gate ] || exit 1
    printf '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":%s}}\n' "$(cat answer.json)"
    printf '%s\n' '{"type":"turn.completed"}'
    exit 0;;
esac
bound
printf '%s\n' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Done"}}' '{"type":"turn.completed"}'
