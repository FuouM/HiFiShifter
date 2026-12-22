# systemPresets.ts

Source: `frontend/src/features/vibrato/systemPresets.ts`

Factory vibrato presets.

## Naming principle

Named by **how they sound**, not by waveform — the user is looking for "that enka-style vibrato", not "a trapezoid wave". The waveform is only an implementation detail, visible and editable in the preset editor.

## Read-only

A system preset has `builtin` true; the editor disables every field, and it can only be "copied as custom" and then changed. This guarantees that factory presets can always be restored, and "I broke it" does not become irreversible.

## i18n

Names go through an explicit `Record` map (`BUILTIN_VIBRATO_PRESET_NAME_KEYS`), with no template concatenation — `keyReferenceIntegrity.test.ts` requires the literal `labelKey` to really exist in the entries, and concatenations like `` `vibrato_preset_${id}` `` cannot pass the check.
