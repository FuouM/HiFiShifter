# midi_edit_op_json.rs

Source: `backend/hifishifter-kernel/tests/midi_edit_op_json.rs`

JSON contract of `MidiEditOp`: **the literals the frontend really sends** must be accepted by the
backend as they are.

## Why a cross-crate test

`MidiEditOp` is an enum: variant names go through `rename_all` (snake_case) while variant
**field** names go through `rename_all_fields` (camelCase). The two attributes live in two
namespaces, and writing only the first produces no compiler or type-check error. What breaks is
only runtime deserialization, and only for the variants whose field names contain an underscore.
The historical symptom was that **the content length could not be changed at all**: the frontend
sent `{"type":"set_length","lengthSec":8}`, the backend wanted `length_sec`,
`serde_json::from_value` failed and the command layer returned `invalid_patch`, while the frontend
silently discarded it at the time, so "clicking OK does nothing".

The value of this test is not asserting "it can be parsed" but that it **copies the literals of the
frontend source variant by variant**. If the frontend renames a key and this file is not updated,
the test turns red; that is the gate that was missing the last time.
