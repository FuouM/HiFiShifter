# payload.rs

Source: `backend/hifishifter-kernel/src/state/payload.rs`

The `TimelineState` payload projection layer: `to_payload`, `to_payload_scoped`,
`to_payload_lite` and recovery of derived clip fields. It is the contract boundary between
the kernel and the frontend / plugin (the slimming of full-graph round trips happens here).
The methods were moved mechanically out of the giant `impl` block in `model.rs` with zero
behavior change; the types live in `super::model`.

## `TimelineState::clip_payload`

The scoped payload must be "the same clip description, only with a smaller range". Writing
the mapping twice means one side eventually misses a new field, and the side that misses it
is the hot path (every edit goes through the scoped payload). The symptom is "a field stops
updating after an edit". Hence one shared projection.

## `TimelineState::to_payload_scoped`

Why not "full payload plus frontend filtering": the payload is deserialized on the WebView
main thread, and a take with 50,000 notes serializes to 4-6 MB. With a few such takes in a
project, every "edit two clips" would move tens of MB although the user only dragged once.

Why `tracks` stays complete: the track array has a few dozen entries of a few dozen bytes
each. Omitting it would need a new "absent = unchanged" contract; keeping it complete means a
smaller change and a smaller regression surface.

## `midi_take_content_hash` and its `filter`

The content hash is a runtime cache key and is not stored in project files, so right after
opening a project, before any edit, `content_hash` is an empty string. The only correct
meaning of an empty string here is "no hash yet". Mapping it to `None` lets the frontend fall
back to the "note count + role" criterion; writing `Some("")` would only make the frontend log
an extra "hash missing" warning.

The filter does not hide the real defect. The actual plugin-side root cause was a hash that
stayed empty after the manifest round (the take projection in `workspace` went through a JSON
round trip without recomputing it); that spot now calls `refresh_hash()`. From then on, content
that the host reads back and content that was written both carry the canonical hash.

## `scoped_payload_tests::scoped_payload_carries_the_same_clip_as_the_full_one`

The whole value of the scoped payload is "the same description of the same clip, just fewer
entries". If it drops a field, the field stays at its old value after an edit, and since every
batch edit uses the scoped payload, that field would never update. The criterion is therefore
field-by-field equality: the JSON of the same clip in both payloads is compared directly.
