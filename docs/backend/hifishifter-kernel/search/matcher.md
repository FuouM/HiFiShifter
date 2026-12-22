# matcher.rs

Source: `backend/hifishifter-kernel/src/search/matcher.rs`

Match decision and tiered scoring between a query and the searched text.

## Why tiers instead of summing

This follows the principle already established in `keybindingSearch.ts` (documented there in
detail). Summing lets entries with many terms win by **quantity**: an entry that touches the query
vaguely in its label, id and group name can stack a high score on every token and outrank the one
that really looks like the query. Taking the highest tier makes "how similar is this" depend on the
strongest signal, not on how many places touch it.

## Tier order

- Literal (`vocal` matches `vocal01.wav`) is highest: transliteration is lossy, and a user who types
  the original text knows the exact spelling, which outweighs any transliteration guess.
- Full-form prefix > full-form substring: for `zhuge` matching names like the Chinese for "main
  verse 01", the one starting with the word should rank first.
- Initials (`cx` matching the Chinese for "undo") come after the full form: initials are a
  **syllable-aligned** abbreviation with little ambiguity, but they are shorter than the full form,
  so the absolute number of false hits is still higher.
- Initials subsequence > fuzzy subsequence: the former only skips characters at syllable
  boundaries, the latter can skip anywhere.
- Fuzzy subsequence is lowest and **off by default**: it is the main source of false hits.

## `MIN_TRANSLIT_LEN`

Without it a one-character query would pull half the disk: `z` would match every file name whose
pinyin contains z. The literal tier is exempt: a one-character literal substring behaves like
today's `contains`.
