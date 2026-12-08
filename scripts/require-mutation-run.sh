#!/usr/bin/env bash
# Require the most recent full mutation run for the immutable release candidate.
set -euo pipefail
sha=${1:?pass the full release commit SHA}
[[ "$sha" =~ ^[[:xdigit:]]{40}$ ]] || { echo "Expected the full release commit SHA" >&2; exit 1; }
runs=$(gh run list --workflow mutations.yml --branch main --commit "$sha" \
  --json headSha,headBranch,event,conclusion,url)
if ! jq -er --arg sha "$sha" '
  map(select(.headSha == $sha and .headBranch == "main"
             and (.event == "schedule" or .event == "workflow_dispatch" or .event == "push")))
  | first | select(.conclusion == "success") | .url
' <<< "$runs"; then
  echo "Release held: no green full mutation run for $sha. Run Mutations on main before tagging." >&2
  exit 1
fi
