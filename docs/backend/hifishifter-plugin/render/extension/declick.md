# declick.rs

Source: `backend/hifishifter-plugin/src/render/extension/declick.rs`

Output seam classification and declick for the extension owner: `apply_output_declick` for the
normal path and `apply_gate_fade_out` for gate-off. All state is atomics plus preallocated
buffers, so the audio thread never allocates or takes a lock.

## `apply_output_declick`

It runs after the output is written. The new source fills the whole block first, then the first
`OUTPUT_DECLICK_FRAMES` frames are crossfaded with the tail of the previous block's output. That
tail is the old-source signal the user just heard, so it is continuous with the old source and no
old snapshot has to be kept.

## `seam`

The decision looks at both sides, not only the previous one. A passthrough source (host audio) and
a processed result are different sources: crossfading them overlays "two voices at once", so that
case must fade in. Two computed results (Raw and Processed) are also different sources: Raw is the
original capture and Processed is neural vocoder output, with unrelated content. Looking only at
the previous side classified `Processed -> Raw` as a same-source switch and linearly overlaid two
unrelated signals over 64 frames, which is the random click users heard.

The criterion is therefore "different source": fade in when either side is passthrough, or when
the two sides do not belong to the same computed content family (Raw and Processed are different
families).

## `family`

`CaptureOutput` has seven values, but a seam only has to answer whether the two sides are the same
source. Passthrough (host audio) versus computed content must fade in; Raw and Processed are two
treatments of the same material and may crossfade; other same-family switches likewise. Writing a
branch per value means re-auditing every combination whenever a value is added, which is how this
code went wrong twice: `Processed` and `Raw` were treated as a same-source switch and two
unrelated signals were overlaid linearly over 64 frames.

## `arm_seam`

The three seam kinds have different widths (1.3 ms / 1.3 ms / 20 ms) and a fade may continue
across blocks. Storing the width in an atomic makes every block of the fade read the same value.

Equal-power weights are used only for two different sources. For FadeIn / FirstBlock the old side
is always 0, so equal power degenerates to a ramp that is flat at both ends (smoother than
linear). WideCrossfade mixes unrelated signals, where linear drops 6 dB at the midpoint. Crossfade
mixes two renders of the same content (correlation near 1), where equal power would add a +3 dB
bump at the midpoint, so linear is correct there. See `Seam::uses_equal_power`.

## `apply_output_declick` body notes

- First block is judged by kind. A kind change (Raw <-> Processed, Processed ->
  PendingSynthesis) is the audible seam; version updates of the same kind (re-render after a
  curve edit) are handled by the `last_token` branch. If the first block's kind differs from the
  stream's last known kind, the previous playback stopped on another source, which was one source
  of clicks at unpredictable positions.
- The two-line form (not `then(|| ...)`) is required: `bool::then` does not call the closure when
  the condition is false, so on the first block `primed_kind` would never be written. The next
  block would then take `0` (the encoding of `Untouched`) as the previous kind and treat a real
  source switch as the same family.
- B0: the armed seam kind (`None` = no source switch) goes to the ledger so it can tell a click
  from a source switch from a click from a coverage boundary.
- True first block: there is no previous tail. The old contract said fading in from zero would
  alter host passthrough samples, but that holds only for passthrough, which is already
  continuous. When the first block is content we computed (Raw / Processed) its starting phase is
  arbitrary, and jumping from zero into the waveform is a classic start-of-playback click. The
  fade-in is scoped to the Capture playback path (the plugin sounding directly on a track). On
  the ARA path the host schedules regions, and block starts and item fades belong to the host; an
  extra fade-in there would change the host's own envelope, and no bug report points at it.
- A first round that never declicked but follows a round that stopped on another source still
  declicks; crossfade vs fade-in depends on whether the old source was passthrough (see `seam`).
- T-A1-1, read-position jump inside one source: the token did not change but audio slipped by a
  small amount at the block boundary (start window close, loop wrap, stream handoff). The tail
  holds the samples actually output by the previous block and is continuous with the old
  position, so one equal-power crossfade is much lighter than swapping the whole source.
- The old value is read before the swap because the crossfade decision depends on the previous
  source, and `swap` discards it.
- Passthrough -> processed does not crossfade: `PendingSynthesis` / `PassThrough` output host
  audio while `Processed` outputs vocoder results. They are different sources, and overlaying
  them sounds like two voices at once, so the result fades in.
- Width comes from `arm_seam`: 64 frames for passthrough seams and same-family switches, 960
  frames for Raw <-> Processed.
- The tail saved for the next switch follows the invariant `tail[0]` = oldest of the last 64
  frames, `tail[63]` = newest. For blocks shorter than 64 frames, the old implementation placed
  samples from index 0 and zero-padded on the right, so the fade-out started at the first frame
  of the block and then read zeros, a whole block length away from "the newest sample at the
  boundary"; every seam on a short-block host got an extra step. Shifting the history left and
  appending keeps the "last 64 frames" invariant.
- Mono bus: channel 0's tail is mirrored into channel 1. The fade state of `arm_seam` is stereo
  (it indexes 0/1 unconditionally) while a mono bus writes only channel 0. Without the mirror the
  crossfade would use residue from the previous playback, which is unattributable noise.
- The ledger entry (B0) is written last so the samples it reads are the already-output ones
  (after declick); `max_step` then describes what the user heard. Measuring before declick would
  give the pre-fade step, which says nothing about whether something audibly clicked.

## `apply_gate_fade_out`

It must be independent of `apply_output_declick`. The latter works in place as
`old*(1-t) + current*t` and relies on the buffer already holding the new block content. In the
gate branch the buffer holds leftovers of the previous block (equal to the input on in-place
hosts), and the following `clear_outputs` would zero the whole block including the freshly faded
64 frames. Fading then clearing wastes the fade; clearing then fading makes `current` always 0.
Neither yields "fade from the previous tail to zero".

The function fills the whole block itself: the first `min(frames, OUTPUT_DECLICK_FRAMES)` frames
fade out from the tail, the rest are zero, and the tail is cleared. Callers therefore must not
call `clear_outputs`.

- `tail[0]` is oldest and `tail[63]` newest; a short-block fade must start from the newest
  `fade` frames, otherwise the boundary still jumps from old samples to zero.
- The divisor is `fade`, not the constant: a block shorter than 64 frames must still reach zero
  inside the block, otherwise it leaves a non-zero tail and the next block starts from zero with
  a new step.
- The silence flag is reported from the actual output. The block usually contains a fade-out
  (not silent), but when the tail was already all zero (first silence, or the second block of a
  continuous silence) the whole block is zero, and reporting silence lets the host skip
  downstream processing. Always reporting "not silent" would run the whole chain at every
  silence start.
- The whole history must be cleared, not just the oldest 64 frames. The fade reads
  `base = history length - fade`, the newest segment. Clearing `0..64` (the oldest) used to make
  the second block onward replay the same frozen tail and fade it again every block, with a
  period equal to the block length (848 frames, about 18 ms): an audible hum near 57 Hz, and
  `any_signal` stayed true so the host thought the block had content.
- `primed_kind` is not set to 0: `primed_kind == 0` means "this stream never output anything", so
  the next block would be a true first block and be output as-is, right after a block that faded
  to silence. Jumping from zero to full content is the audible click. PassThrough semantics are
  borrowed: `apply_output_declick` then treats `fade_from` as all zero and the next block fades
  in linearly.
- This block is already declicked: `force_declick` is a one-shot request consumed by
  `apply_output_declick` on the normal path. The gate path does not go through there, so it would
  leak into the next block and declick a second time when content resumes (heard as a click at
  resume).
