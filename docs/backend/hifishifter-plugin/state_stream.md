# state_stream.rs

Source: `backend/hifishifter-plugin/src/state_stream.rs`

Component state reading and writing against the locked SDK `IBStream`. Short reads and writes
must loop, and a corrupt state must never succeed by accident.

## Why the functions are `pub`

The shape of `IBStream` (vtable slots, short-read loop, length prefix) is a host contract
shared by VST3 and CLAP (the CLAP `clap_istream_t` has the same shape). Both shells call this
module, so there is exactly one implementation at the state-byte level.

## `read_state`

An empty old state is legal. Only an empty stream that the host explicitly reports as successful
is a legal empty state; `result < 0` with `actual == 0` is a **read failure** and must never be
disguised as an empty state, which would make a restore a silent no-op.
