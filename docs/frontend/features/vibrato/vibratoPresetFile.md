# vibratoPresetFile.ts

Source: `frontend/src/features/vibrato/vibratoPresetFile.ts`

Serialization and parsing of vibrato preset files (import / export).

## Format

```json
{ "kind": "hifishifter-vibrato-presets", "version": 1, "presets": [ ... ] }
```

## Why `kind`

This application has at least three kinds of `.json` files (layout / appearance theme / preset), and users picking the wrong file is the most common mistake. Appearance-theme import at that time judged only by "whether the field shape looks right", and another file that happens to have `name`/`colors` would be wrongly accepted. An explicit kind makes "is this our file" a precise comparison.

## Why `version`

The theme format went through a v1→v2 evolution, and presets probably will too. With a version number, when fields are added later one can distinguish "old file, fill defaults" from "new file, newer than the app" — the messages are completely different (the latter is "please upgrade the app", not "wrong file").

## Single and multiple presets share one format

Exporting the current preset = one element in the array. One parser eats both kinds of file; there are not two sets of code.
