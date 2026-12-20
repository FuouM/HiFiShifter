# tempo_integration.rs

Source: `backend/hifishifter-kernel/src/tempo_integration.rs`

Seconds → ticks / quarter notes (QN) over a tempo map with piecewise-constant BPM.

## Why one module

The project MIDI export and the REAPER export integrate the timeline's tempo map; the MIDI Take
export integrates the take's own tempo map. These used to be two copies of the same code in
`midi_export.rs` (`TempoTickConverter` and `TakeTickConverter`), differing only in where the
points came from. `TempoTickConverter::from_points` is now the one integration; `new(timeline,
fallback_bpm)` feeds it the timeline's points at 480 ticks per beat, and the take export filters
its points (finite, BPM > 0) and passes its own PPQ. `midi_export` re-exports the type, so
existing paths are unchanged.

The arithmetic is the same expression in the same order as both copies (ticks accumulated per
segment, QN = ticks / PPQ), so exported files are byte-identical. The only behavioral edge is
the sort: the timeline copy sorted with `partial_cmp` (ties as equal), the take copy with
`total_cmp`; both now use `total_cmp`, which only differs for a `-0.0` and a `0.0` point in the
same map (normalization already removes duplicate positions).

## Parity with the frontend

`tests/fixtures/tempo-map-parity.json` holds hand-written tempo maps and sample times; the
expected QN and ticks are written by the kernel test `tests/tempo_map_parity.rs`
(`HFS_UPDATE_TEMPO_GOLDENS=1` to regenerate). The frontend test
`src/utils/tempoMap/tempoMap.parity.test.ts` checks `secToBeat` / `beatToSec` against the same
values, so the Rust and TypeScript integrations cannot drift apart; a TypeScript engine has to
match them too.
