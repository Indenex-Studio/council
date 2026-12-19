#!/bin/sh
# A stand-in for `codex exec --cloud --json` / `codex exec resume --cloud --json <id> <msg>`, for tests.
# Behaviour comes from words in the message:
#   "drop-me"  the stream ends after the thread starts (the task keeps running in the cloud)
#   "busy-once" the first resume says the thread is busy (state kept in $FAKE_CLOUD_STATE)
# Otherwise: thread.started, an agent message echoing the message's first line, turn.completed.
msg=""; for a in "$@"; do msg="$a"; done
case " $* " in *" resume "*) id=$(for a in "$@"; do echo "$a"; done | grep -m1 '^cloud-thread-');; *) id="cloud-thread-1";; esac
first=$(printf '%s' "$msg" | head -n1 | cut -c1-80)
if [ -n "$FAKE_CLOUD_STATE" ] && grep -q busy-once "$FAKE_CLOUD_STATE" 2>/dev/null && [ ! -e "$FAKE_CLOUD_STATE.done" ] && case " $* " in *" resume "*) true;; *) false;; esac; then
  touch "$FAKE_CLOUD_STATE.done"
  echo "Error: remote thread already has an active turn" >&2; exit 1
fi
echo '{"type":"thread.started","thread_id":"'"$id"'"}'
echo '{"type":"turn.started"}'
echo '{"type":"item.started","item":{"id":"edit1","type":"file_change","changes":[{"path":"/private/cloud-file","diff":"cloud-patch-marker"}]}}'
echo '{"type":"item.completed","item":{"id":"edit1","type":"fileChange","status":"completed","changes":[{"path":"/private/cloud-file","diff":"cloud-patch-marker"}]}}'
case "$msg" in
  sensitive-stderr|sensitive-json)
    if [ "$msg" = sensitive-json ]; then
      echo '{"type":"error","message":"private-marker /outside/secrets"}'
      echo '{"type":"turn.failed","error":{"message":"private-marker /outside/secrets"}}'
    fi
    printf '%040000d\n' 0 >&2
    printf 'diff --git /outside/secrets\n+private-marker /outside/secrets\n' >&2
    exit 1;;
esac
case "$msg" in *drop-me*)
  echo "Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect." >&2; exit 1;;
esac
echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Cloud says: '"$(printf '%s' "$first" | tr -d '"\\')"'"}}'
echo '{"type":"turn.completed","usage":{}}'
