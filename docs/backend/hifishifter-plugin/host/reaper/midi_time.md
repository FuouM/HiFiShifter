# midi_time.rs

Source: `backend/hifishifter-plugin/src/host/reaper/midi_time.rs`

Time base of a host MIDI take: the single place converting source-domain seconds to
project-domain seconds.

## Why a dedicated type

`encode_events` used to multiply the result of `MIDI_PPQFromProjTime` by a hard-coded PPQ literal,
and `parse_expression` divided the ticks of `MIDI_GetAllEvts` by the same literal. Both directions
were wrong, and the error showed only on "imported 480 PPQ files": the host APIs all work in the
take's own PPQ, and that literal is only the default of a new REAPER MIDI item, wrongly taken as a
protocol constant. Evidence from a real project was deterministic: after editing one note every
tick was multiplied by the same factor (240 -> 230,400). With the three coordinates in one type,
"which direction multiplies and which divides" is no longer each call site's freedom.

## Why the rate keeps its sign

REAPER expresses reverse with a negative `D_PLAYRATE`. The source-domain formula
`source = source_start + (project - start) * rate` for `rate < 0` means "the later in the project,
the earlier in the source", matching the host's direction semantics; taking the magnitude would
mirror a reversed take's read-back as a whole. Write-back does not handle reverse (the editor is
read-only on reversed takes), but the same formula holds in both directions, so no second field is
needed.

## Why `HASDATA` PPQ is not read and converted

The five host APIs (`MIDI_GetNote` / `MIDI_GetAllEvts` / `MIDI_SetAllEvts` /
`MIDI_GetProjTimeFromPPQPos` / `MIDI_PPQFromProjTime`) already work in the take's PPQ. Reading PPQ
again just multiplies an already correct coordinate once more and replaces a "protocol constant"
with a "per-take constant", which has a larger error surface.
