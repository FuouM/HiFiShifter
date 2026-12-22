# metronome.rs

Source: `backend/hifishifter-kernel/src/metronome.rs`

Metronome: clicks that follow the grid ruler and the Tempo Map. The tempo-map semantics match
the frontend `utils/tempoMap.ts` segment by segment.

## Design points

- A click is a grid line drawn by the time ruler / background grid (weak grid lines union bar
  lines); a click coinciding with a bar line is accented. The grid step mirrors the frontend
  `gridStepBeats` (dotted x1.5, triplet x2/3). Bar lines expand independently of the weak grid:
  the time ruler also draws bar lines that are off the weak grid (such as 3.5 beats in a 7/8
  segment), and a metronome that followed only the weak grid would lose strong beats.
- Bars and beats are realigned at every Tempo change point (the "local alignment per segment"
  rule of `buildTempoGridLines`): weak grid line = segment start + k x step x seconds per beat;
  bar line = segment start + k x beatsPerBar x seconds per beat. A BPM change point also
  realigns, so the segment start itself is a bar line (leftover beats at the end of a segment
  count as an "incomplete bar", consistent with `beatToBarBeat`).
- Swing only acts on odd cells of weak grid lines (same formula as `swingAt` /
  `swingOffsetSec`); bar lines never shift.
- Time-signature carry mirrors `effectiveTimeSignatures`: null follows the previous point, the
  seed is 4/4 (consistent with `DEFAULT_TIME_SIGNATURE` / `effective_time_signature_at`).
- The click table (an ascending list of `MetronomeClick`) is pre-expanded on the command layer
  and swapped into `MetronomeRt::schedule` through `EngineCommand::SetMetronomeSchedule`. The RT
  callback only does a binary search plus a little overlay synthesis; tails across blocks are
  carried by `MetronomeVoices` (cleared wholly by generation on a table swap, so old and new
  never stack).
- The mixdown export (offline) contains no metronome; this module exists only on the realtime
  callback path.

## `MetronomeRt::store_schedule`

The table is stored first and then the generation is advanced (Release): RT that sees the new
generation sees the new table, so "before the change + after the change" clicks never stack
after a swap.

`swap` is used instead of `store`: `store` is equivalent to `drop(swap(v))` and would drop the
old table immediately on this thread. But the old table is still held by the audio callback at
that moment (it only notices the generation change at the next block), so the callback would
become the last holder and a table of tens of thousands of clicks would be destructed on the
realtime thread. Instead the old table is handed to the staging area and released later by this
thread; see `crate::rt_retirement`.
