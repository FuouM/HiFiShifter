# interchange

Source: `backend/hifishifter-kernel/src/interchange/`

Project and clipboard interchange formats, moved out of the app (`src-tauri/src/import/`) so
the format code lives in the kernel with no Tauri, lock or audio-engine dependency. A future
port implements this module once, against its tests.

| Module | Format | Direction |
| --- | --- | --- |
| `reaper::parser` | RPP text (project files and REAPERMedia clipboard) | read and write |
| `reaper::import` | RPP data to `TimelineState` | import |
| `reaper::export` | selected clips to REAPERMedia clipboard | export |
| `reaper::pan` | REAPER/HiFiShifter pan sign | both |
| `vocalshifter` | `.vshp` / `.vsp` binary and the VocalShifter clipboard | import |
| `paths` | cross-platform absolute-path test, lexical normalisation, `resolve_import_path` | import |
| `common` | track palette, new ids, audio-extension test, segment cross-fade length | import |
| `merge` | the shared tail that merges an import into the current timeline (`ParamsMerge`) | import |

Callers (the app's `commands/reaper*.rs`, `commands/vocalshifter*.rs`,
`commands/timeline_clipboard.rs`) still own locking, undo checkpoints, engine updates and
pitch-analysis scheduling; between them they call `merge::merge_import` with the
`ParamsMerge` mode of their command and `merge::pitch_source_roots`.

Pages: [reaper/import.md](reaper/import.md), [reaper/parser.md](reaper/parser.md),
[vocalshifter.md](vocalshifter.md).
