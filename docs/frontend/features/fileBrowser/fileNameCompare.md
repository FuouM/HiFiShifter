# fileNameCompare.ts

Source: `frontend/src/features/fileBrowser/fileNameCompare.ts`

Natural-order comparison of file names — the goal is to match the order of Windows Explorer.

## Why `Intl.Collator` cannot be used directly

Measured (Node/ICU, same source as WebView2):

1. **Han and Latin come in the opposite order.** `Intl.Collator("zh-CN").compare("a", "中")` returns 1 — ICU's zh collation puts Han characters **before** Latin letters, while Explorer puts Latin first. So "English first, then Chinese" becomes "Chinese first, then English".
2. **Punctuation order differs.** `compare("_", ".")` returns -1 (ICU's DUCET sorts underscore before period), while Explorer sorts `.` before `_` by code point. The consequence is that `song.wav` sorts **after** `song_extra.wav` — the file with the shorter prefix comes later, and the whole group looks reversed.

Neither is an option that "configuring the collator" can change: ICU's punctuation weights and script order are fixed contents of the collation table. So a per-character comparison is done here, borrowing the locale collator only **between letters** (Chinese by pinyin, ignoring case and diacritics), and handling everything else by explicit rules.

## Rules (aligned with Explorer)

- Characters fall into three classes: symbol/whitespace < digit < letter;
- between symbols, by **code point** (`.` before `_`);
- digit runs by **numeric value** (`2` before `10`);
- between letters: non-CJK before CJK, within the same class leave it to the locale collator;
- when one is a prefix of the other, the shorter comes first.
