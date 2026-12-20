# process.rs

Source: `backend/hifishifter-clap/src/process.rs`

The semantics of the CLAP audio callback: one block of host audio goes into the shared render path.

## Why there is only one path

Every branch of "what should this block sound like" (capture observation, phase decision, gating,
snapshot output, offline degradation) lives in `ExtensionOwner::process_audio`, the same one as VST3.
The shell only **translates**: it turns the buffers and transport of `clap_process_t` into an
`AudioBlock` + `Option<BlockContext>`, then maps the outcome to a CLAP return code.

## Why the Capture form also goes through here

It used to use another stack (`CaptureHost::on_process` + a separate `RenderEngine`): one block of
audio had two sets of bookkeeping, two timelines and two renderers. That stack was deleted: the two
forms differ only in "is there an ARA document", not in "how the audio is processed".

## Why the time facts are an `Option`

`clap_process_t::transport` may be null. A null transport and "project frame 0" are two different
things: the former is "the host did not tell us where this block is", the latter is a legal position.
The shared layer treats the former as `None` (realtime silence, offline reports NotReady), the same
criterion as VST3's `process_context == nullptr`; reading a null transport as position 0 would make
offline blocks take audio from the start of the snapshot.

## `process_audio`

Processes one block of host audio and returns the outcome of the shared path.

Why the precision is decided first: a 64-bit plane cannot be read: `data32` is null, so the neutral
block has zero channels. That is exactly the "silent but present" degradation, and the precision must
be accounted for first so the UI can say why it is silent (`CaptureStore::unsupported_precision`).
It is the same trade-off as VST3's `silence_unsupported_sample_size`.

Why a multi-bus layout is refused: see `audio::output_layout_supported`: an output bus not covered by
`AudioBlock` would keep the residue samples of the host buffer. VST3 answers `UnsupportedFormat` for
the same shape and this gives the same outcome.

Process mode: CLAP has only one authoritative source for "offline render mode" (see
`AudioState::is_offline`).
