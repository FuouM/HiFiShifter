# block_context.rs

Source: `backend/hifishifter-plugin/src/block_context.rs`

Host-ABI-independent description of one audio block's timing facts.

## Why it exists

Capture observation ([`ExtensionOwner::capture_observe`](crate::render::extension::ExtensionOwner)) reads
one batch of facts: the sample rate of the block, project position, playing/recording bits, continuous
time, music time, tempo and the cycle range. These used to appear in signatures in the VST3
`ProcessContext` form, so any other format wanting the same logic first had to forge a VST3 struct, which
treats the ABI as an intermediate language; if the VST3 SDK struct changed, the CLAP-side adaptation would
follow it wrongly and silently.

This layer now describes facts only: the VST3 side reads the bits once in `BlockContext::from_vst3`, the
CLAP side builds the same struct from `clap_event_transport_t`, and both then run the same code.

## Why buffers are not here

Audio planes use `hifishifter_capture::recorder::InputBlock`: it is already format-independent
(`planes: [Option<&[f32]>; 2]` plus start, frame count, sample rate and playing bit), and capture logic
already faces only it. Creating a parallel block type would only add one more translation layer.

## `BlockContext::system_time`

Why it is always `None` on CLAP: CLAP's `steady_time` is an in-process monotonic count, not the same
quantity as VST3's nanosecond system time; putting it in the same field would make the diagnostic reading
lie.

## `BlockContext::time_signature`

Why an `Option` like tempo: "the host said nothing in this block" and "the host said 0/0" are different
things, and the former must keep the last valid reading.

## `BlockContext::state_bits`

Why the shape is kept: the `state` column of the diagnostic ring is a field read by field logs and by
existing tests; replacing it with booleans would change the format of the diagnostic bundle. The bit map is
rebuilt only here and other consumers still see only facts.

## `BlockContext::from_vst3`

Why it is centralised: the VST3 `state` bits are the only place in this repository that must be decoded
by SDK semantics; after decoding, every consumer sees only booleans and `Option`, and none does its own
bit masking. Why `pub`: it is the only entry through which the `hifishifter-vst3` shell turns the host's
`ProcessContext` into the neutral description; CLAP does not take this path (it builds `BlockContext`
fields directly).
