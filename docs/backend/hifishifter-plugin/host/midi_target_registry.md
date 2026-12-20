# midi_target_registry.rs

Source: `backend/hifishifter-plugin/src/host/midi_target_registry.rs`

The single conversion between a clip id and a host MIDI target.

## Why a separate module

One clip has names in two places: the presentation layer gives it this instance's namespace prefix
(`hfs-ui-{pid}-{n}-host-item-{guid}`) while the command layer only knows the bare identity
(`host-item-{guid}`). The conversion used to be scattered over every command's
`strip_prefix("host-item-")`; one place missed shows up as "visible in the UI, but clicking says the
clip is not found". With one function "how to compute the bare identity" has one answer.

## Why cut at the **last** occurrence instead of `strip_prefix`

The prefix is only added by the presentation layer, and it adds **this instance's** namespace, which
may itself contain text such as `host-item-` (project or track names take part in assembling it).
Taking the position of the last occurrence lands both shapes (bare / namespaced) on the same key and
never mistakes text in the namespace for part of the identity.

## `MidiTargetError`

Why a single variant: "not found" is the only possible failure. The conversion itself cannot fail
(any string yields a key) and "the computed key is not in the table" is the same conclusion. It
carries a **protocol code** rather than a sentence so the frontend can classify it into
`midi_fail_*` text instead of showing host wording to the user.
