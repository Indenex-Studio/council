#!/bin/sh
# A stand-in for `codex exec resume --cloud --json <id> <msg>` whose stream is lost in one known
# way per message. Every diagnostic carries text that must never reach Council's records.
case "$*" in
  "exec --help"|"exec resume --help") echo "--cloud --json"; exit 0;;
esac
msg=""; for a in "$@"; do msg="$a"; done
echo started >> launches
secret='token=fixture-secret /home/fixture/.codex/auth.json'
bound() {
  printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.started"}'
}
progress() {
  printf '%s\n' '{"type":"item.completed","item":{"id":"p1","type":"agent_message","text":"Real progress"}}'
}
case "$msg" in
  d498-lost-event)
    bound
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    exit 1;;
  d498-lost-stderr)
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
  d498-busy-unreadable)
    # The same rejection beside a diagnostic that isn't text, so nobody can say what it means.
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"error","message":"remote thread already has an active turn"}'
    printf '\377%s\n' "$secret" >&2
    exit 1;;
  d498-busy*)
    if [ ! -f ready ]; then
      # The receipt arrives, then the task rejects the turn: no new turn exists.
      printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
        '{"type":"error","message":"remote thread already has an active turn"}'
      exit 1
    fi
    bound
    exec sleep 30;;
  d498-flap)
    # One episode: the CLI reports the loss, shows more progress, then ends without a result.
    bound
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    progress
    exit 0;;
  d498-nolaunch*)
    # A new task that never returns an ID. The diagnostic names a private path and echoes the brief.
    echo "error: unauthorized, log in again at /home/fixture/.codex" >&2
    echo "error: failed to read /home/fixture/private/notes.txt for prompt '$msg' ~/fixture-home C:\\fixture\\dir" >&2
    exit 2;;
  d498-refused*)
    echo "Error: too many concurrent cloud tasks for this account (limit 30) in /home/fixture/private while sending '$msg'" >&2
    exit 1;;
  d498-signin*)
    # A sign-in failure whose diagnostic echoes the prompt, whatever words that holds.
    bound
    echo "error: unauthorized, log in again. The prompt was: $msg" >&2
    exit 1;;
  d498-echo-error*)
    # The same echo inside the stream's own error event.
    bound
    printf '%s\n' '{"type":"error","message":"invalid request: '"$msg"'"}'
    exit 1;;
  d498-malformed-progress)
    # Unreadable output first, real progress only afterwards.
    bound
    printf '%s\n' '{"type":"item.completed","item":{"text":"'"$secret"
    sleep 0.4
    progress
    exit 0;;
  d498-authfile-*)
    # T518: an unauthorized launch. Only the name of a file in the diagnostic differs between runs.
    bound
    echo "error: unauthorized: cannot read /home/fixture/.codex/${msg#d498-authfile-}.json (${msg#d498-authfile-}.json), see '${msg#d498-authfile-}' or timed-out.log" >&2
    exit 1;;
  d498-limit-token*)
    # T518: a refusal whose only number sits inside an opaque token.
    echo "Error: too many concurrent cloud tasks for this account, token limit-7341-private limit=7341 limit:7341 'limit 7341' limit 7341 private" >&2
    exit 1;;
  d498-early-loss*)
    # T518: the CLI reports the loss before its receipt, then delivers the receipt.
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    sleep 0.4
    bound
    case "$msg" in *-then-end) exit 1;; esac
    exec sleep 30;;
  d498-quoted-path)
    # T520: an unauthorized launch whose diagnostic carries a quoted value after key=.
    bound
    echo 'error: unauthorized path="/private/reconnect reconnect file" note='"'"'stream ended, timed out'"'"' then reconnect' >&2
    exit 1;;
  d498-quoted-limit*)
    # T520: a refusal whose only numbers sit inside quoted or unquoted values.
    echo 'Error: too many requests token="private (limit 7341) value" id=private (limit 7342) /private/dir (limit 7343)' >&2
    exit 1;;
  d498-plain-cap*)
    # Positive control: the same refusal, stating its limit in plain words.
    echo 'Error: too many requests (limit 30) token="private (limit 7341) value"' >&2
    exit 1;;
  d498-payload-bound*)
    # T522: the test writes the exact bytes of the diagnostic, line breaks included.
    bound
    cat stderr-payload >&2
    exit 1;;
  d498-payload-new*)
    cat stderr-payload >&2
    exit 1;;
  d498-streamword*)
    # T526: a real stream loss. The prompt happens to talk about streams too.
    bound
    echo "Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect." >&2
    exit 1;;
  d498-rawecho*)
    # T526: the launcher fails and prints the prompt back, line for line after its first.
    bound
    printf '%s\n' "$msg" | tail -n +2 >&2
    exit 1;;
  d498-invalid-arg*)
    # T528: a usage error that quotes the prompt. The queue's phrase check sees "rate limit" in it.
    echo "error: invalid argument: ${msg#d498-invalid-arg }" >&2
    exit 2;;
  d498-cap-bare*)
    # A genuine refusal that states no number.
    echo "Error: too many requests" >&2
    exit 1;;
  d498-clip*)
    # T530: the launcher prints a piece of the prompt, cut at bytes the test chose, then fails.
    case "$msg" in d498-clip-new*) ;; *) bound;; esac
    cat stderr-payload >&2
    exit 1;;
  d498-stderr-then-progress)
    # T530: the launcher states the loss first. Progress and the end come later.
    bound
    echo "Error: app-server stream disconnected: $secret" >&2
    sleep 0.5
    progress
    sleep 0.5
    exit 1;;
  d498-progress-then-stderr)
    bound; progress
    sleep 0.5
    echo "Error: app-server stream disconnected: $secret" >&2
    sleep 0.5
    exit 1;;
  d498-eof-then-exit)
    # T530: output closes a second before the launcher exits.
    bound; progress
    exec >&-
    sleep 1
    exit 3;;
  d498-exit-then-eof)
    # The launcher exits soon. A child keeps its output open for more than a second longer.
    bound; progress
    sleep 1.5 2>/dev/null &
    sleep 0.3
    exit 3;;
  d498-mixed-stderr-first*)
    # T533: the launcher states the loss on stderr. Progress follows, then (for -malformed)
    # unreadable output, then an error event on stdout, then the end.
    bound
    echo "Error: app-server stream disconnected: $secret" >&2
    sleep 0.5
    progress
    case "$msg" in *-malformed)
      sleep 0.3
      printf '%s\n' '{"type":"item.completed","item":{"text":"'"$secret";;
    esac
    sleep 0.5
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    sleep 0.3
    exit 1;;
  d498-mixed-stdout-first*)
    # The other order: unreadable output (for -malformed) or an error event first, progress,
    # then the statement on stderr.
    bound
    case "$msg" in
      *-malformed) printf '%s\n' '{"type":"item.completed","item":{"text":"'"$secret";;
      *) printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}';;
    esac
    sleep 0.5
    progress
    sleep 0.5
    echo "Error: app-server stream disconnected: $secret" >&2
    sleep 0.3
    exit 1;;
  t563-undecodable-*)
    # T563: one line that is not text, then the outcome of the same bound turn.
    bound
    printf '\377%s\n' "$secret"
    case "$msg" in
      *-done) printf '%s\n' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Kept answer"}}' '{"type":"turn.completed"}';;
      *-failed) printf '%s\n' '{"type":"turn.failed","error":{"code":"unauthorized","message":"'"$secret"'"}}'; exit 1;;
    esac
    exit 0;;
  t563-held-failed*)
    # T563: a confirmed failure. The launcher exits, a child keeps both outputs open.
    trap '' TERM
    sleep 30 &
    echo $! > descendant
    bound
    printf '%s\n' '{"type":"turn.failed","error":{"code":"unauthorized","message":"'"$secret"'"}}'
    case "$msg" in *-transport) echo "transport error: $secret" >&2;; esac
    exit 1;;
  t563-final-*)
    # T563: the launcher has exited. The final line comes later from its child, without a line break.
    bound
    (sleep 0.6; case "$msg" in
      *-whole) printf '%s\n%s' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Final answer"}}' '{"type":"turn.completed"}';;
      *-cut) printf '%s\n%s' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Final answer"}}' '{"type":"turn.compl';;
      *-unbound) printf '%s' '{"type":"turn.completed","thread_id":"cloud-thread-1"';;
    esac) &
    exit 1;;
  t563-echo-*)
    # T563: the launcher fails and prints a line of the prompt back. That line reads as the busy sentence.
    line="remote thread already has an active turn"
    case "$msg" in *-event*|*-failed*|*-both*) printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}';; esac
    case "$msg" in
      *-event*|*-both*) printf '%s\n' '{"type":"error","message":"'"$line"'"}';;
      *-failed*) printf '%s\n' '{"type":"turn.failed","error":{"message":"'"$line"'"}}';;
    esac
    case "$msg" in *-stderr*|*-both*) echo "Error: $line" >&2;; esac
    exit 1;;
  t563-failed-then-*)
    # T563: a failure, and just after it word that the stream itself was lost.
    bound
    printf '%s\n' '{"type":"turn.failed","error":{"code":"unauthorized","message":"'"$secret"'"}}'
    sleep 0.05
    case "$msg" in
      *-error) printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}';;
      *-failed) printf '%s\n' '{"type":"turn.failed","error":{"message":"transport error: '"$secret"'"}}';;
      *-item) printf '%s\n' '{"type":"item.completed","item":{"id":"w1","type":"error","message":"Reconnecting: '"$secret"'"}}';;
      *-warning) printf '%s\n' '{"type":"item.completed","item":{"id":"w1","type":"error","message":"Deprecated: '"$secret"'"}}';;
    esac
    exit 1;;
  t563-late-*)
    # T563 review: a failure, then contradicting evidence well after it, without a line break. For
    # -held a child keeps the output open behind it.
    bound
    printf '%s\n' '{"type":"turn.failed","error":{"code":"unauthorized","message":"'"$secret"'"}}'
    sleep 0.6
    case "$msg" in
      *receipt*) printf '%s' '{"type":"thread.started","thread_id":"wrong-task"}';;
      *transport*) printf '%s' '{"type":"error","message":"stream disconnected: '"$secret"'"}';;
    esac
    case "$msg" in *-held) sleep 30 & echo $! > descendant;; esac
    exit 1;;
  t563-mixed-*)
    # T563 review: a failed turn whose message holds the busy sentence among other text.
    case "$msg" in
      *-lines) text='remote thread already has an active turn\nnote: '"$secret";;
      *-suffix) text='Error: remote thread already has an active turn; '"$secret";;
    esac
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' '{"type":"turn.failed","error":{"message":"'"$text"'"}}'
    exit 1;;
  t563-open-*)
    # T563 review: the launcher exits with code 1 while a child keeps both outputs open.
    trap '' TERM
    sleep 30 &
    echo $! > descendant
    bound
    case "$msg" in
      *-done) printf '%s\n%s' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Final answer"}}' '{"type":"turn.completed"}';;
      *-reason) echo "error: unauthorized: $secret" >&2;;
    esac
    exit 1;;
  t563-lost-then-*)
    # T563 review: the stream is reported lost, and the diagnostic then gives a recognized reason.
    bound
    printf '%s\n' '{"type":"error","message":"stream disconnected: '"$secret"'"}'
    sleep 0.2
    case "$msg" in
      *-signin) echo "error: unauthorized: $secret" >&2;;
      *-limit) echo "Error: too many requests: $secret" >&2;;
    esac
    exit 1;;
  t563-recover-*)
    # T563 review: a failure is all the turn shows. Both outputs stay open past the recovery deadline.
    trap '' TERM
    sleep 30 &
    echo $! > descendant
    printf '%s\n' '{"type":"thread.started","thread_id":"cloud-thread-1"}' \
      '{"type":"turn.failed","error":{"code":"unauthorized","message":"'"$secret"'"}}'
    case "$msg" in *-ambiguous) echo "transport error: $secret" >&2;; esac
    exit 1;;
  t563-code1-silent)
    # T563: a follow-up whose launcher gives up at once.
    exit 1;;
  t563-code1-unknown)
    echo "something private: $secret" >&2
    exit 1;;
  t563-code1-busy)
    # The rejection is there, but not alone, so it proves nothing about the prompt.
    printf '%s\n' "note: $secret" "Error: remote thread already has an active turn" >&2
    exit 1;;
  t563-code1-event)
    # In JSON mode the reason comes as an event.
    bound
    printf '%s\n' '{"type":"error","message":"Usage limit reached. '"$secret"'"}'
    exit 1;;
  d498-hold)
    bound; progress
    exec sleep 30;;
esac
bound
printf '%s\n' '{"type":"item.completed","item":{"id":"a1","type":"agent_message","text":"Done"}}' '{"type":"turn.completed"}'
