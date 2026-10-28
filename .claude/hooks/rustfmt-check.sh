#!/bin/bash
# PostToolUse on Edit|Write: report rustfmt drift in the edited .rs file back to the agent.
# CI's `cargo fmt --check` backs this up for edits that bypass Edit/Write.
file=$(jq -r '.tool_input.file_path // empty')
case "$file" in *.rs) ;; *) exit 0 ;; esac
[ -f "$file" ] || exit 0
command -v rustfmt >/dev/null || exit 0
if ! out=$(rustfmt --check --edition 2024 "$file" 2>&1); then
  echo "rustfmt: $file is not formatted. Run 'make fmt' (cargo fmt --all)." >&2
  head -20 <<<"$out" >&2
  exit 2
fi
