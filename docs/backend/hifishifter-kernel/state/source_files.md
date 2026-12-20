# source_files.rs

Source: `backend/hifishifter-kernel/src/state/source_files.rs`

The `TimelineState` source-file integrity layer: inventories the audio files a project
references and decides whether they were modified or deleted externally.

## Why a separate file

Media identity and change detection are self-contained. The methods were moved mechanically out
of the giant `impl` block in `model.rs` with zero behavior change; the type definitions still
live in `super::model`.
