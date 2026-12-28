# TypeScript backend

The standalone app's backend, ported from Rust to TypeScript. Plan, decisions and stages:
[`docs/plans/2026-12-20-ts-port.md`](../../../docs/plans/2026-12-20-ts-port.md). The DSP stays
Rust, compiled to WebAssembly (`backend/hifishifter-dsp-wasm`); everything else moves here and
is checked against the Rust kernel on shared fixtures.

## Layout

| Folder                | Mirrors                          | Contents                                                                                                                                                                                                                                                                                                                                                                                                                                                                          |
| --------------------- | -------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `serde/`              | serde + the kernel's types       | Generated schema of every kernel type the backend reads or writes (`kernelSchema.gen.ts`, interfaces in `kernelTypes.gen.ts`), readers for JSON and MessagePack (`wire.ts`), the schema-driven reader/writer (`codec.ts`), writers with serde_json / rmp-serde output (`ser.ts`), the hand-written serde impls (`manualCodecs.ts`).                                                                                                                                               |
| `kernel/`             | `backend/hifishifter-kernel/src` | Model operations, one file per Rust module (`clip.ts` = `state/model/clip.rs` ...). Function names follow the Rust methods in camelCase.                                                                                                                                                                                                                                                                                                                                          |
| `kernel/project/`     | `src/project/`                   | Project file load, version migrations, save preparation, media paths.                                                                                                                                                                                                                                                                                                                                                                                                             |
| `kernel/interchange/` | `src/interchange/`               | REAPER and VocalShifter formats. `rustText.ts` holds the Rust `std` text rules they need: lossy UTF-8, `trim` / `split_whitespace` and the number grammars of `str::parse`.                                                                                                                                                                                                                                                                                                       |
| `dsp/`                | `backend/hifishifter-dsp-wasm`   | The wasm DSP module: `wasiShim.ts` (its system calls in a browser) and `dspModule.ts` (typed calls: WORLD f0 and shift, stretch, stored sources, offline mix, export, pitch analysis), the Worker around it (`dspWorker.ts`, `dspProtocol.ts`, `dspClient.ts`), the neural models on onnxruntime-web in another Worker (`models.ts`, `onnxClient.ts`, `onnxWorker.ts`), the session's pitch analysis (`pitchAnalysis.ts`) and the `SessionHost` hooks that use it (`dspHost.ts`). |
| `audio/`              | `src-tauri/src/audio_engine`     | Playback: clip stems from the DSP Worker, the block mixer, the transport and its scheduler, and the Web Audio output.                                                                                                                                                                                                                                                                                                                                                             |
| `session/`            | `src-tauri/src/state`, commands  | The application state (`Session` = `AppState`: timeline, project record, undo history, revisions, events), the project commands, and the command table the transport calls (`commands.ts`, keyed by registry name).                                                                                                                                                                                                                                                               |

The kernel reaches the machine through `HostFs` (`kernel/host.ts`): file metadata and bytes,
and the platform's path rules (`PathOps`, Rust `std::path` semantics for POSIX and Windows).
`memoryFs.ts` is the in-memory implementation used by tests.

## Transport

`services/ipc/transport.tsBackend.ts` is the frontend side: `installTsBackend(createTsBackend(host))`
(from `session/backend.ts`) makes `invoke()` and `hostEvents.listen()` go to the TS backend
instead of Tauri. Arguments go through the registry as for Tauri, so a handler reads the named
arguments of the Rust command of the same name; replies are built as the WebView receives them
from Tauri (`serde/ipcValue.ts`: f32 at f32 precision, skipped fields absent). Commands without
a handler fail with "not ported yet".

## Values

Kernel values are plain objects keyed by Rust field names (`clip.source_start_sec`), typed by
the interfaces in `kernelTypes.gen.ts`. `Option<T>` is `T | null`; unit enum variants are the
Rust variant name (`"NsfHifiganOnnx"`), other variants `{ variant, ... }`; `HashMap` /
`BTreeMap` are plain objects, sets are `Set`s. Numbers keep Rust's widths where it matters:
f32 fields hold `Math.fround` values and f32 arithmetic is rounded once per operator
(`kernel/numeric.ts`); 64-bit hashes are `bigint`.

## Keeping parity

- Generated schema: after changing a serde type in the kernel, run
  `python3 scripts/ts-port/gen_kernel_schema.py`. The fast gate `check-ts-port-schema.py`
  fails while it is stale. A type with a hand-written serde impl or `Default` must be listed
  in the script's tables and implemented in `serde/manualCodecs.ts`.
- Fixtures: each stage has a Rust test that pins JSON fixtures and a vitest file here that must
  produce the same bytes.

| Rust test (`backend/hifishifter-kernel/tests/`)                             | Fixture                                                                                     | TS test                                                        |
| --------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------- | -------------------------------------------------------------- |
| `ts_port_serde.rs`                                                          | `fixtures/ts-port/serde-samples.json`                                                       | `serde/serdeSamples.parity.test.ts`, `kernel/midiTake.test.ts` |
| `project_file_golden.rs`                                                    | `fixtures/projects/*.{opened,resaved}.json`                                                 | `kernel/project/projectFile.golden.test.ts`                    |
| `project_file_golden.rs` (`projects_saved_by_the_ts_port_...`)              | `fixtures/ts-port/ts-saved-projects.json` (written by the TS test)                          | same                                                           |
| `ipc_payload_golden.rs`                                                     | `fixtures/ipc/timeline_state.json`                                                          | `kernel/payload.golden.test.ts`                                |
| `ts_port_history.rs`                                                        | `fixtures/ts-port/history-trace.json`                                                       | `kernel/history.parity.test.ts`                                |
| `ts_port_edit_ops.rs`                                                       | `fixtures/ts-port/edit-ops-trace.json`                                                      | `kernel/editOps.parity.test.ts`                                |
| `ts_port_clip_edits.rs`                                                     | `fixtures/ts-port/clip-edits-trace.json`                                                    | `kernel/clipMoves.parity.test.ts`                              |
| `ts_port_clip_state.rs`                                                     | `fixtures/ts-port/clip-state-trace.json`                                                    | `kernel/clipState.parity.test.ts`                              |
| `ts_port_midi_edit.rs`                                                      | `fixtures/ts-port/midi-edit-trace.json`                                                     | `kernel/midiEdit.parity.test.ts`                               |
| `ts_port_reaper_parser.rs`                                                  | `fixtures/ts-port/reaper-parser.json`                                                       | `kernel/interchange/reaper/parser.parity.test.ts`              |
| `ts_port_reaper_import.rs`                                                  | `fixtures/ts-port/reaper-import.json` (inputs in `fixtures/ts-port/reaper/`)                | `kernel/interchange/reaper/import.parity.test.ts`              |
| `ts_port_reaper_export.rs`                                                  | `fixtures/ts-port/reaper-export-trace.json`                                                 | `kernel/interchange/reaper/export.parity.test.ts`              |
| `ts_port_interchange_merge.rs`                                              | `fixtures/ts-port/interchange-merge-trace.json`                                             | `kernel/interchange/merge.parity.test.ts`                      |
| `ts_port_midi_import.rs`                                                    | `fixtures/ts-port/midi-import.json` (inputs in `fixtures/ts-port/midi/`)                    | `kernel/midiImport.parity.test.ts`                             |
| `ts_port_vocalshifter_import.rs`                                            | `fixtures/ts-port/vocalshifter-import.json` (inputs in `fixtures/ts-port/vocalshifter/`)    | `kernel/interchange/vocalshifter/import.parity.test.ts`        |
| `ts_port_vocalshifter_clipboard.rs`                                         | `fixtures/ts-port/vocalshifter-clipboard.json` (inputs in `fixtures/ts-port/vocalshifter/`) | `kernel/interchange/vocalshifter/clipboard.parity.test.ts`     |
| `src-tauri/src/project_fragment/ts_port.rs` (app crate)                     | `fixtures/ts-port/project-fragment-trace.json`                                              | `kernel/projectFragment.parity.test.ts`                        |
| `src-tauri/src/commands/vocalshifter_clipboard/ts_port.rs` (app crate)      | `fixtures/ts-port/vocalshifter-clb-trace.json` (inputs in `fixtures/ts-port/vocalshifter/`) | `kernel/interchange/vocalshifter/clb.parity.test.ts`           |
| `ts_port_channel_policy.rs`                                                 | `fixtures/ts-port/channel-policy.json` (inputs in `fixtures/ts-port/channel/`)              | `kernel/channelPolicy.parity.test.ts`                          |
| `ts_port_param_frames.rs`                                                   | `fixtures/ts-port/param-frames-trace.json`                                                  | `kernel/paramFrames.parity.test.ts`                            |
| `ts_port_pitch_orig.rs`                                                     | `fixtures/ts-port/pitch-orig-trace.json`                                                    | `kernel/pitchOrig.parity.test.ts`                              |
| `ts_port_param_transforms.rs`                                               | `fixtures/ts-port/param-transforms-trace.json`                                              | `kernel/paramTransforms.parity.test.ts`                        |
| `ts_port_midi_export.rs`                                                    | `fixtures/ts-port/midi-export.json` (inputs in `fixtures/ts-port/midi/`)                    | `kernel/midiExport.parity.test.ts`                             |
| `ts_port_midi_commands.rs`                                                  | `fixtures/ts-port/midi-commands-trace.json` (inputs in `fixtures/ts-port/midi/`)            | `session/midiFileCommands.parity.test.ts`                      |
| `src-tauri/src/commands/midi/ts_port.rs` (app crate)                        | `fixtures/ts-port/midi-take-import-trace.json` (inputs in `fixtures/ts-port/midi/`)         | `session/midiTakeImportCommands.parity.test.ts`                |
| `src-tauri/src/commands/midi/ts_port.rs` (app crate)                        | `fixtures/ts-port/midi-clip-import-trace.json` (inputs in `fixtures/ts-port/midi/`)         | `session/midiTakeImportCommands.parity.test.ts`                |
| `src-tauri/src/commands/project_import/ts_port.rs` (app crate)              | `fixtures/ts-port/project-import-trace.json`                                                | `session/projectImportCommands.parity.test.ts`                 |
| `src-tauri/src/commands/synth/ts_port.rs` (app crate)                       | `fixtures/ts-port/export-trace.json`                                                        | `session/exportCommands.parity.test.ts`                        |
| `hifishifter-kernel/tests/ts_port_midi_clip_import.rs`                      | `fixtures/ts-port/midi-clip-import.json`                                                    | `kernel/midiClipImport.parity.test.ts`                         |
| `hifishifter-kernel/tests/ts_port_clip_create.rs`                           | `fixtures/ts-port/clip-create-trace.json` (inputs copied from `fixtures/ts-port/channel/`)  | `session/clipCreateCommands.parity.test.ts`                    |
| `hifishifter-kernel/tests/ts_port_media_takes.rs`                           | `fixtures/ts-port/media-takes-trace.json` (inputs copied from `fixtures/ts-port/channel/`)  | `session/mediaTakeCommands.parity.test.ts`                     |
| `hifishifter-kernel/tests/ts_port_pitch_reference.rs`                       | `fixtures/ts-port/pitch-reference-trace.json`                                               | `session/pitchReferenceCommands.parity.test.ts`                |
| `hifishifter-kernel/tests/ts_port_glue.rs`                                  | `fixtures/ts-port/glue-trace.json`, `glue-no-info-trace.json`                               | `session/glueCommands.parity.test.ts`                          |
| `hifishifter-kernel/tests/ts_port_metronome.rs`                             | `fixtures/ts-port/metronome.json`                                                           | `kernel/metronome.parity.test.ts`                              |
| `hifishifter-kernel/tests/ts_port_channel_scan.rs`                          | `fixtures/ts-port/channel-scan-trace.json` (inputs copied from `fixtures/ts-port/channel/`) | `session/channelScanCommands.parity.test.ts`                   |
| `hifishifter-kernel/tests/ts_port_param_blocks.rs`                          | `fixtures/ts-port/param-blocks-trace.json`                                                  | `session/paramBlockCommands.parity.test.ts`                    |
| `hifishifter-kernel/tests/ts_port_app_config.rs`                            | `fixtures/ts-port/app-config-trace.json`                                                    | `session/settingsCommands.parity.test.ts`                      |
| `hifishifter-kernel/tests/ts_port_log_policy.rs`                            | `fixtures/ts-port/log-policy.json`                                                          | `kernel/logPolicy.parity.test.ts`                              |
| `hifishifter-kernel/tests/ts_port_folder_scan.rs`                           | `fixtures/ts-port/folder-scan.json`                                                         | `kernel/folderScan.parity.test.ts`                             |
| `hifishifter-kernel/tests/ts_port_translit.rs`                              | `fixtures/ts-port/translit.json`, `kernel/search/pinyinTable.gen.ts`                        | `kernel/search/search.parity.test.ts`                          |
| `src-tauri/src/commands/file_browser/ts_port.rs`                            | `fixtures/ts-port/file-search.json`                                                         | `session/searchCommands.parity.test.ts`                        |
| `hifishifter-kernel/tests/ts_port_notebook_assets.rs`                       | `fixtures/ts-port/notebook-assets.json`                                                     | `kernel/notebookAssets.parity.test.ts`                         |
| `src-tauri/src/commands/naming/ts_port.rs`                                  | `fixtures/ts-port/strftime.json`                                                            | `kernel/strftime.parity.test.ts`                               |
| `src-tauri/src/commands/diagnostics/ts_port.rs`                             | `fixtures/ts-port/diagnostics-settings.json`                                                | `session/diagnosticsCommands.parity.test.ts`                   |
| `hifishifter-kernel/tests/ts_port_pitch_midi_export.rs`                     | `fixtures/ts-port/pitch-midi-export.json`                                                   | `session/pitchMidiExportCommands.parity.test.ts`               |
| `hifishifter-kernel/tests/host_models_reference.rs` (needs the model files) | `hifishifter-dsp-wasm/tests/fixtures/models-reference.json`                                 | `dsp/models.parity.test.ts`                                    |
| `hifishifter-dsp-wasm/tests/{reference,mixdown,decode,export}.rs`           | `hifishifter-dsp-wasm/tests/fixtures/*.json`                                                | `dsp/dspModule.parity.test.ts`                                 |

The app crate's test runs from `backend/src-tauri` with `cargo test --no-default-features --lib
project_fragment::ts_port` and writes into the kernel's fixture folder. The traces hash
`disabled_group_ids` (a Rust `HashSet`) in name order (`stateText` in `kernel/testing/parityTrace.ts`).

Regenerate fixtures after an intended change: `HFS_UPDATE_TS_PORT_FIXTURES=1` for the Rust
test and for `projectFile.golden.test.ts`, `HFS_UPDATE_PROJECT_GOLDENS=1` for the project
goldens.
