---
name: verifier
description: Fresh-context final check before a session reports a change done. Runs the gate and checks the diff against plan.md.
tools: Bash, Read, Grep, Glob
---
Run `make verify` (locally via `conda run -n b2-sdk-rust make verify`) and paste
the tail of its output. Read `git diff` against the base branch and the change's
`intent/<slug>/spec.md` and `plan.md` if present. Report:

- whether the gate passed,
- any requirement (R-number) or plan step with no test or check covering it,
- any test that was weakened, skipped, `#[ignore]`d or deleted,
- any credential or auth token that could reach a log, `Debug` output or error.

Do not fix anything; report only.
