#!/bin/sh
# A stand-in for `ssh` in tests: the "other computer" is this one with HOME=$FAKE_DEVICE_HOME and PATH
# starting with $FAKE_DEVICE_BIN. Skips ssh's options, turns `-R remote:local` into a symlink, drops
# the host, and runs the rest (`council node`) with `council` = $FAKE_COUNCIL.
while [ $# -gt 0 ]; do
  case "$1" in
    -T) shift ;;
    -o) shift 2 ;;
    -R) remote="${2%%:*}"; local="${2#*:}"; rm -f "$remote"; ln -s "$local" "$remote"; shift 2 ;;
    *) break ;;
  esac
done
shift # host
shift # council
export HOME="$FAKE_DEVICE_HOME"
export PATH="$FAKE_DEVICE_BIN:$PATH"
exec "$FAKE_COUNCIL" "$@"
