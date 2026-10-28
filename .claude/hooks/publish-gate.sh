#!/bin/bash
# PreToolUse gate on Bash: block `cargo publish` from agent sessions.
# Releases go through a reviewed release process; there is no approval the agent can supply.
input=$(cat)
cmd=$(jq -r '.tool_input.command // empty' <<<"$input" 2>/dev/null) || cmd=""

deny() {
  jq -n --arg reason "$1" '{hookSpecificOutput: {
    hookEventName: "PreToolUse",
    permissionDecision: "deny",
    permissionDecisionReason: $reason}}'
  exit 0
}

[ -z "$input" ] && deny "publish-gate received no tool input; refusing to guess."

# Check each command segment, so `cargo publish --dry-run && cargo publish` is still caught.
while IFS= read -r seg; do
  if grep -Eq '(^|[^[:alnum:]_-])cargo([[:space:]]+\+[^[:space:]]+)?[[:space:]]+publish' <<<"$seg" &&
     ! grep -Eq -- '--dry-run' <<<"$seg"; then
    deny "Publishing to crates.io is not done from an agent session. Ask the maintainer to cut the release through the reviewed release process. 'cargo publish --dry-run' is allowed."
  fi
done < <(tr ';&|' '\n\n\n' <<<"$cmd")
exit 0
