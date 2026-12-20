# interchange::vocalshifter

Source: `backend/hifishifter-kernel/src/interchange/vocalshifter.rs` (children: `vocalshifter/format.rs`, `vocalshifter/clipboard.rs`)

Parses VocalShifter project files (`.vshp` / `.vsp`) and converts them into a HiFiShifter
`TimelineState`. The format is binary, little endian, made of several data blocks. Supported
block types: PRJP, TRKP, ITMP, Itmp, Ctrp, Time.

## `build_imported_track_params`

Assembles a root `TrackParamsState` from the imported `pitch_edit` target and the extra curves.

Import does not forge `pitch_orig`: `pitch_orig` is the analysis baseline (only analysis /
assembly writes it). The VocalShifter target line only writes `pitch_edit`; with
`pitch_orig_key = None` / `pitch_layout_key = None`, `build_pitch_job` schedules the analysis
naturally. The old implementation cloned `pitch_edit` into `pitch_orig` and then ran into the
equality normalisation of the read path, which zeroed the whole target line.

## `build_extra_curves_from_accumulators`

VocalShifter's DYN is an **absolute level multiplier** and its edit effect = target / original.
On import this multiplicative effect is folded into the `volume` curve, so the loudness after
import matches what is heard in VocalShifter. No `dyn_*` curve is written: this project's
dynamics parameter is expressed as "the user-drawn `dyn` target level + a baseline analysed in
the background from the original voice", which has a different source and meaning than the
VocalShifter dyn field, and carrying it over directly would double count with the folding in
`volume`.

## `resolve_audio_path`

Cross-platform absolute paths must pass through unchanged: a VSP may come from another
platform, `/Users/...` is not absolute on Windows, and joining it would give a forged path that
cannot exist (see `import_paths`).
