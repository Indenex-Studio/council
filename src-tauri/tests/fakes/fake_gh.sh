#!/bin/sh
# A stand-in for `gh`: appends each call (one line, args separated by |) to $FAKE_GH_LOG and prints
# canned JSON.
log="${FAKE_GH_LOG:-/dev/null}"
printf '%s' "$1" >> "$log"; shift_args="$*"
for a in "$@"; do :; done
printf '%s\n' "$(printf '|%s' "$@" | cut -c2-)" | sed 's/^/ /' >> "$log"
case "$1 $2" in
  "issue list") echo '[{"number":5671,"title":"Weapon grip","state":"OPEN","url":"https://github.com/X/H/issues/5671","labels":[],"assignees":[]},{"number":12,"title":"Taken","state":"OPEN","url":"u","labels":[{"name":"claimed"}],"assignees":[]}]' ;;
  "issue view") echo '{"number":5671,"title":"Weapon grip","state":"OPEN","url":"https://github.com/X/H/issues/5671","labels":[],"assignees":[],"body":"Make the grip follow the haft.","comments":[]}' ;;
  "label list") echo '[{"name":"bug"}]' ;;
  "issue create") echo 'https://github.com/X/H/issues/9000' ;;
  "pr create") echo 'https://github.com/X/H/pull/77' ;;
  "pr view") echo '{"state":"OPEN","url":"https://github.com/X/H/pull/77"}' ;;
  "project item-add") echo '{"id":"PVTI_new"}' ;;
  "api repos/X/H/branches/topic/work") cat "$log.head" ;;
  "api repos/X/H/branches/not/pushed") echo 'Branch not found' >&2; exit 1 ;;
  "api repos/X/H/compare/"*) cat "$log.compare" ;;
  "api repos/X/H/contents/src/a%20b.rs?ref="*) cat "$log.file" ;;
  "api repos/X/H/issues/5671") echo '{"number":5671}' ;;
  "api repos/X/H/issues/77") echo '{"number":77,"pull_request":{"url":"u"}}' ;;
  "api graphql") echo '{"data":{"repositoryOwner":{"projectV2":{"id":"PVT_1","title":"Board","url":"https://github.com/orgs/X/projects/1","field":{"id":"F1","options":[{"id":"o1","name":"Todo"},{"id":"o2","name":"In Progress"}]},"items":{"pageInfo":{"hasNextPage":false,"endCursor":null},"nodes":[{"id":"PVTI_a","type":"ISSUE","updatedAt":"","status":{"name":"Todo","optionId":"o1"},"content":{"__typename":"Issue","number":5671,"title":"Weapon grip","state":"OPEN","url":"https://github.com/X/H/issues/5671","repository":{"nameWithOwner":"X/H"},"assignees":{"nodes":[]},"labels":{"nodes":[]}}}]}}}}}' ;;
  *) : ;;
esac
