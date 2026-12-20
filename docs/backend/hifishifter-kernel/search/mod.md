# mod.rs

Source: `backend/hifishifter-kernel/src/search/mod.rs`

Search: CJK transliteration plus tiered matching.

## Why a separate module

Transliteration and matching are **pure functions** consumed in two places:

- the backend directory walk (`commands/file_browser.rs`): file search must happen on this side,
  otherwise the file names of the whole directory tree would have to be sent to the frontend and
  filtered there;
- the frontend index (it fetches the forms in bulk through the `transliterate` command): the
  shortcut panel does its matching on the JS side, but the transliteration rules share one
  implementation with this module.

If each side had its own transliteration, any drift in the "heavy" heteronym handling would make a
search for `chongzuo` hit in files but miss in shortcuts. Such an inconsistency is very hard to
trace, so there can be only one copy of the rules.

## `SearchOptions::include_dirs`

Whether **directories** are also produced as results (default no, keeping existing callers
unchanged). Why a per-query parameter and not a persisted preference: the call site derives it from
the "media files only" view option (the file browser passes `!mediaOnly`, quick search passes
nothing). Putting it into `SearchSettings` would turn one view switch into two independently
drifting truths.

## `SearchOptions::include_hidden`

Whether dot-prefixed hidden items are included (default no). `search_files_recursive` used to skip
dot-prefixed names unconditionally, inconsistent with `include_hidden` of `list_directory`: the same
directory showed an item in the listing but could not find it in search. This field aligns both.

## `MAX_DIR_RESULTS`

Why directories do not take slots of `max_results`: the file side has `stop_at = max x oversampling
factor` and then truncates by relevance. If directories competed with files for slots in the same
`hits`, a tree with hundreds of subdirectories would push the file results out entirely, while the
user is searching for files. The two channels truncate separately; the directory side only needs to
be sufficient (nobody scrolls to the 50th folder in search results).

## `transliterate_batch`

Batch because the shortcut panel transliterates hundreds of action names, and one call each would be
hundreds of IPC round trips. The frontend only does string comparison with the result; the
transliteration rules (heteronym cap, long-vowel omission, hangul decomposition) are all in this
module and not reimplemented in the frontend.
