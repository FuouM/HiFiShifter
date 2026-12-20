# diagnostics.rs

Source: `backend/hifishifter-plugin/src/render/extension/diagnostics.rs`

Diagnostic readouts of the extension owner: the block-level ring, the buffer-write audit and the
capture/click report. The audio thread only writes atomics; formatting is done off-thread.

## Output-fully-written audit

It answers "did any frame of this block never get written". With stereo every branch fills the
whole block, so the count should always be 0. A non-zero value has only three sources: a bus with
more than 2 channels (`pass_through` writes only the first two planes), a short block, or a new
branch that forgot to write. All three mean the user hears the previous content. The audio thread
records atomics and the actor formats; the same tier is reported once per playback to avoid one
line per block.

## Why `aliased` / `in_place` are in the log

They are field evidence that the block should not have been prefilled. On an in-place host,
`unwritten=0` plus `aliased=2` is the healthy shape, while `unwritten>0` is a real missed write.
Without these two columns the field only shows an unattributable 0. `scrubbed` is the number of
non-finite samples zeroed when a write was missed (see `render_block`). It was once logged with
`log::debug!` on the audio thread right at the dropout scene caused by the missed write, and
taking the log lock only amplified the failure, so it now rides on the periodic line.

## Output arbitration tier record (I-2)

"One playback has a single content source" can be counted directly: whenever the tier differs
between adjacent blocks, that switch may be audible as a click. The audio thread does one integer
comparison and two atomic writes; the report belongs to the non-realtime thread (see
`log_capture_report`).

## Restore readouts in the diagnostics bundle

A failed restore used to leave only one `log::warn!` line, so users could not answer "was the
parameter read back at all". The three restore fields are that answer: 0 = never tried, 1 =
applied, 2 = waiting for document readiness / retrying, 3 = failed.
