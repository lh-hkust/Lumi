# Golden vectors

The expected-output side of input/output comparison tests. This
directory is the **golden table**: one golden file per test case, paired
with its input file in the parent `fixtures/` directory by file-name
stem (naming, referencing, and hygiene rules live in the parent
[README.md](../README.md)).

## Convention

- `fixtures/<stem>.<input-ext>` (input) + `golden/<stem>.<golden-ext>`
  (expected output) = one comparison case. The pairing key is the stem.
- One case per file — no multi-case mega-files; a failing test name
  should point at exactly one case.
- The golden file holds the expected value exactly as the code must
  produce it (for Phase 1 signatures: the byte-exact digest string the
  Python original emits), nothing else — no commentary lines inside,
  explanations go into the test or the commit message.

## Regeneration policy

Golden files never change as a side effect of running tests. They are
updated only by an explicit edit in a commit that also changes the
behavior under test, with the reason stated — see "Rules" in the parent
README.

## Current state

Phase 0 lands the convention only: this README is the sole content, as
no real vectors exist before the signature engine (Phase 1). When the
first vectors land, this note is replaced by the actual table:

```
sign_request_basic.txt      ← expected signature for the basic request case
sign_request_empty_path.txt ← expected signature for the empty-path edge case
…
```
