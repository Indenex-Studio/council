#!/bin/sh
# A stand-in for `codex exec --cloud --json` / `codex exec resume --cloud --json <id> <msg>`, for tests.
# Behaviour comes from words in the message:
#   "drop-me"  the stream ends after the thread starts (the task keeps running in the cloud)
#   "busy-once" the first resume says the thread is busy (state kept in $FAKE_CLOUD_STATE)
# Otherwise: thread.started, an agent message echoing the message's first line, turn.completed.
msg=""; for a in "$@"; do msg="$a"; done
case " $* " in *" resume "*) id=$(for a in "$@"; do echo "$a"; done | grep -m1 '^cloud-thread-');; *) id="cloud-thread-1";; esac
first=$(printf '%s' "$msg" | head -n1 | cut -c1-80)
if [ "$FAKE_CLOUD_STATE" = "$PWD/cloud-state" ] && grep -q busy-once "$FAKE_CLOUD_STATE" 2>/dev/null && [ ! -e "$FAKE_CLOUD_STATE.done" ] && case " $* " in *" resume "*) true;; *) false;; esac; then
  touch "$FAKE_CLOUD_STATE.done"
  echo "Error: remote thread already has an active turn" >&2; exit 1
fi
echo '{"type":"thread.started","thread_id":"'"$id"'"}'
echo '{"type":"turn.started"}'
case "$first" in fail-before-capture*)
  echo '{"type":"turn.failed","error":{"message":"fixture task failed"}}'
  exit 1;;
esac
case "$msg" in *drop-me*)
  echo "Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect." >&2; exit 1;;
esac
python3 - "$msg" <<'PY'
import base64, hashlib, json, re, sys
msg = sys.argv[1]
ticket = re.search(r"Council private capture ticket ([a-f0-9]{32})", msg).group(1)
sha = lambda b: hashlib.sha256(b).hexdigest()
manifest = json.dumps(dict(base="a"*40, head="a"*40, files=[
    dict(name="changes.patch", size=0, sha256=sha(b""))])).encode()
prefix = "COUNCIL_FILE_V2 " + ticket
out = prefix + " manifest " + base64.b64encode(manifest).decode() + " COUNCIL_FILE_V2\n"
if "truncate-me" not in msg:
    out += prefix + " end " + sha(manifest) + " COUNCIL_FILE_V2\n"
print(json.dumps({"type":"item.completed","item":{"type":"command_execution",
    "status":"completed","exit_code":0,"aggregated_output":out}}))
PY
echo '{"type":"item.completed","item":{"id":"i1","type":"agent_message","text":"Cloud says: '"$(printf '%s' "$first" | tr -d '"\\')"'"}}'
echo '{"type":"turn.completed","usage":{}}'
