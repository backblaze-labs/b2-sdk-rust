#!/usr/bin/env bash
# Update only the workflow's own issue. Keep credentials and live test output out of it.
set -euo pipefail

result=${1:?missing live job result}
run_url=${2:?missing live run URL}
title='Live integration tests are failing on main'
repo=${GH_REPO:?missing repository}

number=$(gh api --paginate "repos/$repo/issues?state=open&creator=github-actions%5Bbot%5D&per_page=100" |
  jq -sr --arg title "$title" '
    [ .[][] | select(.title == $title and .user.login == "github-actions[bot]" and .pull_request == null) ]
    | sort_by(.number) | .[0].number // empty')

case "$result" in
  failure)
    body="Live integration tests failed on main. See the [workflow run]($run_url) for the result summary."
    if [[ -n "$number" ]]; then
      gh issue comment "$number" --body "$body"
    else
      gh issue create --title "$title" --body "$body"
    fi
    ;;
  success)
    if [[ -n "$number" ]]; then
      gh issue close "$number" --comment "Live integration tests passed on main. [Workflow run]($run_url)."
    fi
    ;;
  *) exit 2 ;;
esac
