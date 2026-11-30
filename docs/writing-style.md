---
type: reference
title: "Writing style"
description: "These rules help people read the B2 Rust SDK documentation and rustdoc."
status: active
stale_after: 2027-05-30T00:00:00Z
owner: team:applied-ai
---
# Writing style

These rules help people read the SDK documentation and rustdoc. They are inspired by
[ASD-STE100 Issue 9](https://www.asd-ste100.org/), but use our own words; they are not the standard, and
copy no standard text or dictionary.

Apply these rules to new and edited documentation and rustdoc. Do not apply them to `CHANGELOG.md`,
dated records, or historical design records. Do not apply them to `SECURITY.md` or `CODE_OF_CONDUCT.md`
until their owners agree.

## Rules

1. **Do:** Put one idea in each sentence. Aim for about 20 words or fewer in steps and 25 or fewer in descriptions.
   **Instead of:** Start the upload and check the result. **Write:** Start the upload. Check the result.
2. **Do:** Use active voice. Name who or what does the action.
   **Instead of:** The file is uploaded. **Write:** The client uploads the file.
3. **Do:** Write steps as commands. Give one action per step.
   **Instead of:** You set the flag and run the command. **Write:** Set the flag. Run the command.
4. **Do:** Use one word for one meaning, as shown in the term table.
   **Instead of:** Transfer the object. Upload the item. **Write:** Upload the object.
5. **Do:** Use simple verbs, such as use, make, start, stop, send and get. Avoid idioms and phrasal verbs.
   **Instead of:** Kick off the upload. **Write:** Start the upload.
6. **Do:** Keep articles: a, an and the.
   **Instead of:** Set flag for bucket. **Write:** Set the flag for the bucket.
7. **Do:** Use plain words. Avoid empty intensifiers such as simply, just, very, robust and seamless.
   **Instead of:** Simply send the request. **Write:** Send the request.
8. **Do:** Avoid unclear pronouns. Repeat the noun when "it" could mean two things.
   **Instead of:** The client sends the request when it starts. **Write:** The client sends the request when the client starts.
9. **Do:** Use "must" for a requirement, "can" for an ability and "should" for a recommendation.
   **Instead of:** "The client may retry." **Write:** "The client can retry." (ability)
10. **Do:** Put the condition before the action.
    **Instead of:** Retry the request if it times out. **Write:** If the request times out, retry the request.
11. **Do:** Give exact numbers and units. Avoid "a few", "many" and "soon".
    **Instead of:** Wait a few seconds. **Write:** Wait 3 seconds. Use this change only when 3 seconds is known to be correct.
12. **Do:** Keep paragraphs to about six sentences or fewer. Use a list for a sequence.
13. **Do:** Never change identifiers, flags, error strings, code or URLs.
    **Instead of:** Rename `Client::new` for style. **Write:** Keep `Client::new` unchanged.
14. **Do:** Change wording only. Never change meaning.
    **Instead of:** Replace a requirement with a recommendation. **Write:** Keep the requirement.

## Rustdoc

- The crate sets `#![warn(missing_docs)]`. Every public item carries a doc comment. `make doc` runs
  `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, so a missing doc or a broken intra-doc link fails
  `make verify`.
- Start with a one-sentence summary in the third person present tense: "Uploads an object to a bucket."
  Put detail after a blank line.
- Document the contract that a caller cannot read from the signature, under the standard headings
  `# Errors` (each error variant and when it occurs), `# Panics` (only if the function can panic) and
  `# Cancel safety` for async functions where it matters. Do not repeat the types.
- Write examples as doctests. A doctest must compile and run offline: use the simulator or a
  `MockTransport`, never real credentials. Mark a snippet `no_run` only when it needs the network, and
  never use `ignore` to hide a failing example.
- Link types and methods with intra-doc links, such as [`Client`], and not with plain code spans.
- Use "must", "can" and "should" as in rule 9. Put a unit in every number and limit.

## Error messages

- Start with a lowercase word and end without a period, so the message composes in a chain
  (`Display` for `thiserror` variants).
- State what failed and the object it failed on. Add the B2 status and code when B2 returned them.
- Never put an application key, master key, authorization token or SSE-C key in an error. Wrap secrets
  in a type whose `Debug` redacts.
- Do not change an existing error string without a changelog entry. Callers and tests can match it.

## Register and attribution

- Write in a technical, professional register. Do not write conversational or chatty text in docs,
  comments, commit messages, PR descriptions or issue text.
- Comments explain why, not what. Delete dead code instead of commenting it out.
- Do not add AI attribution (a "Generated with" footer or a `Co-Authored-By` line naming an AI tool) to
  commits or PRs in this repo. The contribution is in the author's name.

## Terms

Public identifiers and B2 API field names never change.

| Concept | Terms |
| --- | --- |
| B2 stored data | Use "object" for a B2 object in the high-level API. Use "file" for a local file or where the B2 operation's contract calls it a file. |
| Application authorization | Use "application key" for that credential, "authorization token" for a token, and "SSE-C key" for encryption material. Never use a bare "key" when the meaning is unclear. |
| Storage container | Use "bucket". |
| Large-file units | Use "part" for a B2 large-file part and "chunk" for an SDK buffer or download chunk. |
| Sending data | Use "upload" for a transfer to B2 and "write" for writing local data. |
| Receiving data | Use "download" for a transfer from B2 and "read" for reading local input. |
| Retry | Use "retry" for repeating a request and "attempt" for counting each try, including the first. |

## Meaning-preservation checklist

- Keep numbers, units and limits unchanged.
- Keep the strength of "must", "should" and "can" unchanged.
- Keep security wording and credential rules unchanged.
- Keep compatibility and "Breaking" statements unchanged.
- Check each statement against the code or B2 contract. If you cannot verify a statement, flag it. Do not guess.
- Do not hide a contradiction with a simpler sentence.

## How to check

Count the words in each sentence to estimate sentence length.
Count sentences over 25 words and review them for separate ideas.
Count likely passive-voice sentences and check whether each one names the actor.
Run `make doc` to confirm every public item has docs and every doctest and link resolves.
