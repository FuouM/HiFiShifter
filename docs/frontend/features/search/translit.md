# translit.ts

Source: `frontend/src/features/search/translit.ts`

Frontend-side match judgement: the same rules and tiers as the backend `search::matcher`.

## Why write it again here

File search is in the backend (directory traversal cannot move to the frontend), while the shortcut panel is in the frontend (hundreds of action names; an IPC on every keystroke would make typing sluggish). **The transliteration rules exist only once** — the forms are produced by the backend `transliterate` command; the frontend only does "string comparison over these forms", which is this file. It contains no language knowledge (no pinyin table, no kana table), so it cannot drift.

## Why the rules are copied exactly and not "roughly similar"

Two places giving different hit sets for the same query is the hardest class of inconsistency to track down (the user only feels "this search works sometimes and sometimes not"). So the tier constants, length thresholds and judgement order in this file correspond one by one to `matcher.rs`, and the test cases share the same vectors (see `translit.test.ts` and the `tests` module of `matcher.rs`).
