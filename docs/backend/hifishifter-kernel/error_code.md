# error_code

Source: `backend/hifishifter-kernel/src/error_code.rs`

`ErrorCode` is the complete list of bare, machine-readable error codes the app and the kernel
send to the frontend (refactor plan item T9). Each variant's `code()` returns the exact string
the code sent before the enum existed, so nothing on the wire changed; the frontend keeps
matching on the same strings.

## Why one enum

The codes were string literals spread over about 40 files (`Err("clip_not_found".into())`,
`json!({"ok": false, "error": "import_parse_failed"})`, `message: Some("source_missing")`).
Nothing listed them, so a port or a new frontend had no way to know the full set. With the
enum:

- `ErrorCode::ALL` is the list, grouped by domain in the source;
- `tests/fixtures/error-codes.txt` is the same list as text, pinned by
  `error_codes_match_the_golden_list`;
- `frontend/src/shell/errorCodes.contract.test.ts` reads that file and fails when the frontend
  maps or compares a code the backend no longer sends.

## Scope

- Only bare codes. A message built with `format!` (a code plus detail, such as
  `parse_failed: ...`) stays a string.
- Codes owned by crates below the kernel stay there: `hifishifter-clipboard`
  (`VsClipboardError::code`) and `hifishifter-host-link`. Plugin-only codes stay in the plugin.
- The many `Result<_, String>` signatures are unchanged: call sites build the same `String`
  from `ErrorCode::X.code()` (or `ErrorCode::X.into()`). Changing signatures to typed errors is
  a later, per-domain step.

## Adding a code

Add the variant to the right group in `error_codes!`, add the string to
`tests/fixtures/error-codes.txt` (sorted), and use `ErrorCode::X.code()` at the site.
