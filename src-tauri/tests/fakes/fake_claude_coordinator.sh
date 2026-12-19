#!/bin/sh
# A stand-in for a Claude coordinator: answers every message with a short reply (and echoes the start
# of what it was told, so tests can see notes arrive).
while IFS= read -r line; do
  case "$line" in
    *'"request_id":"council-ready"'*)
      echo '{"type":"control_response","response":{"subtype":"success","request_id":"council-ready","response":{}}}'
      ;;
    *'"type":"user"'*)
      echo '{"type":"system","subtype":"init","session_id":"coord-sess","model":"fake"}'
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Noted."}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"Noted.","permission_denials":[]}'
      ;;
  esac
done
