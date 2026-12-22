# host_value.rs

Source: `backend/hifishifter-kernel/src/host_value.rs`

Whether two floats reported by the host are the same quantity: the single criterion in the
whole repository.

## Why it is needed

Host readings are almost always f64, while the same quantity in the model is often f32
(`playback_rate` / gain). Add the round trip between "seconds quantized to samples" and
"samples recomputed from seconds", and a value read back carries a relative error of about
1e-7. If "changed or not" were decided with a purely absolute threshold (even 1e-9), this
normal rounding would be judged a real edit. A criterion that is too strict does not just
"refresh once too often"; it treats one edit as another: a split is taken for a stretch, and the
whole parameter line is squeezed into half of the range (see
`editor::param_geometry::ClipGeometry::rate`).

## Why a relative plus an absolute term

The relative term absorbs floating-point round trips on large values (in a long project
`start_sec` reaches 1e4 seconds, where a 1e-7 relative error is about 1 ms). The absolute term
covers values near 0, where no relative term is usable. 1e-6 s at 48 kHz is under 1/20 of a
sample: a "change" below that scale cannot be an edit made by the user.

## Uniqueness

Plugin-side binding, split planning, the pre-write-back check, the clipboard, the completion
gate and the geometry classifier all call this one function
(`host::geometry::host_value_compatible` is only an alias). Two copies of the threshold would
create a window where "planning accepts, binding rejects", which the user sees as "this edit is
occasionally refused".
