#!/bin/sh
# A stand-in for `claude -p --input-format stream-json`, for tests. For every user message: an init
# line, a Bash tool call that needs approval, then (after the control_response) a result.
# A message containing "limit-me" ends with a usage-limit error instead.
n=0
private=no
while IFS= read -r line; do
  case "$line" in
    *control_response*)
      if [ "$private" = yes ]; then
        private=no
        echo '{"type":"result","subtype":"success","is_error":false,"result":"Declined","permission_denials":[{"tool_name":"Bash","tool_input":{"command":"private-denial-marker"}},{"tool_name":"Bash","tool_input":{"command":"private-denial-marker"}},{"tool_name":"Bash","tool_input":{"command":"other-profile-block"}}]}'
        continue
      fi
      case "$line" in *'"allow"'*) out="allowed" ;; *) out="denied" ;; esac
      echo '{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_'$n'","content":"'$out'"}]}}'
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"text","text":"Finished: '$out'."}]}}'
      echo '{"type":"result","subtype":"success","is_error":false,"result":"Finished: '$out'.","permission_denials":[]}'
      ;;
    *private-denial-fixture*)
      private=yes
      echo '{"type":"system","subtype":"init","session_id":"sess-fake","model":"fake"}'
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"denial-tool","name":"Bash","input":{"command":"private-denial-marker"}}]}}'
      echo '{"type":"control_request","request_id":"denial-req","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"private-denial-marker"}}}'
      ;;
    *limit-me*)
      echo '{"type":"system","subtype":"init","session_id":"sess-fake","model":"fake"}'
      echo '{"type":"rate_limit_event","rate_limit_info":{"status":"rejected","resetsAt":1797649200}}'
      echo '{"type":"result","subtype":"success","is_error":true,"api_error_status":429,"result":"You have hit your weekly limit","permission_denials":[]}'
      ;;
    *'"type":"user"'*)
      n=$((n+1))
      echo '{"type":"system","subtype":"init","session_id":"sess-fake","model":"fake"}'
      echo '{"type":"assistant","parent_tool_use_id":null,"message":{"content":[{"type":"tool_use","id":"toolu_'$n'","name":"TodoWrite","input":{"todos":[{"content":"Touch the file","status":"in_progress"}]}},{"type":"tool_use","id":"toolu_'$n'","name":"Bash","input":{"command":"touch x"}}]}}'
      echo '{"type":"control_request","request_id":"req-'$n'","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"touch x"},"description":"Create x"}}'
      ;;
    *interrupt*)
      echo '{"type":"result","subtype":"error_during_execution","is_error":true,"result":"interrupted","permission_denials":[]}'
      ;;
  esac
done
