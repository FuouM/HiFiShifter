# gain_layer_tests.rs

Source: `backend/hifishifter-kernel/src/state/gain_layer_tests.rs`

Contract tests for gain layering: the item layer and the take layer are two separate knobs, and
any single write may change only one layer.

## Why a separate file

The invariant spans three modules: the kernel patch, the plugin write-back receipt and the
frontend payload field names. It was violated once: the timeline's inline edit sent the **item**
layer value on the bare `gain` key, while the backend read the bare `gain` as the **take** layer.
In the field this showed up as a pair of mirrored readings (`gain=4.0 expected 1.0` and
`gain=1.0 expected 4.0`), and users saw the knob bounce back.
