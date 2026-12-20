# translit.rs

Source: `backend/hifishifter-kernel/src/search/translit.rs`

CJK to Latin transliteration: Han to pinyin, kana to romaji, hangul to decomposed jamo.

## What problem it solves

Search used to have only one means, "lowercase substring" (`stem_lower.contains(query)` in the file
browser, `includes` in the shortcut panel). A Chinese user searching for a file named with Chinese
characters had to switch to a Chinese IME and type the characters; a Japanese user searching for
a Japanese file name in katakana had to switch to a Japanese IME. This module transliterates both the searched text
and the query into **Latin forms**, so `zhuge` / `bokaru` / `chexiao` hit directly.

## Why a separate module

The file is pure functions, with no IO and no state: the input of `translit()` is a string plus
switches, the output a `Translit`. File search (the backend directory walk) and shortcut search (the
frontend index) share this one implementation. If each side had its own copy, any drift in the
"heavy" heteronym handling would make `chongzuo` hit in files and miss in shortcuts, an
inconsistency that is very hard to trace.

## Why not `deunicode`

One crate covers all languages, but measured (release, incremental): deunicode costs +460 KB and 86
ms per 50,000 file names, while pinyin costs +240 KB and 39 ms. For Han it also yields `"Che Xiao"`
(per-character mapping + space + capitalisation), while users type `chexiao`; joined forms would
need our own space removal and case normalisation. Its only irreplaceable ability (hangul
romanisation) is covered by three constant tables of 19 + 21 + 28 entries, see `HANGUL_*`.

## `MAX_VARIANTS`

Why a cap is mandatory: the number of combinations is the product of the readings per character;
a name that repeats a heteronym phrase four times is 3 x 2 x 3 x 2 x ... and explodes
exponentially without a gate. 8 covers the vast majority of real file names (measured: 8
combinations for one common two-character word, 7 for another) and bounds the worst case at 8x
matching cost.

## `fold_text`

Measured: full-width `VOCAL.wav` becomes `vocal.wav`, `Etude` with an accent becomes `etude`, the
`fi` ligature becomes `fi`, circled `1` becomes `1`. NFKC handles full-width and ligatures, NFD plus
mark removal handles diacritics. Side effect: u-umlaut is stripped to `u`. The pinyin side therefore
replaces u-umlaut with `v`/`u` **first** and then goes through this function (see `romanize`);
otherwise the `lu` with umlaut of the Chinese character for "green" could never match the user's
`lv`.

## `translit`

Pure-ASCII fast path: most file names of a directory walk take it (NFKC is the identity on ASCII, and
per-character folding would even be slower). It is also the only path taken when `needs_translit`
says false.

Japanese long vowel: a katakana "vocal" with a long-vowel mark is transliterated to `bookaru`, but users often type `bokaru`. The
method is to remove the long-vowel mark and transliterate again, rather than guessing in the result
which vowel to delete.

## `romanize`

A continuous kana run is converted at once: the entry of wana_kana is `&str`, and per-character calls
multiply tokenising and matching cost by the character count (measured 6.3 us per name for the whole
string; per character is worse). The kana "initials" are the consonant skeleton (`bookaru` to
`bkr`); this is independent of the Korean choseong switch: it holds for any text containing kana, and
turning it off would disable Japanese abbreviation search entirely.

## `push_consonant_skeleton`

Why not "the first letter of each kana": Japanese syllables are CV, so the first letter is the
consonant itself, but the long-vowel mark and contracted sounds make "which character is which
syllable" misalign. Deleting vowels directly gives the consonant string, consistent with the
consonant search habit of Japanese IMEs, and syllable boundaries need not be known.

## Hangul in `heteronym_variants`

Hangul has no heteronyms; choseong is a **separate searchable form** (`initials`) and must not be
mixed into the full-form variants. Mixing it in would let two-character abbreviations such as `hg`
hit at the high "full-form prefix" tier, which does not match their real information content (just
the initial consonant string).
