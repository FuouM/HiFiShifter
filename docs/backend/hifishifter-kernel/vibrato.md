# vibrato.rs

Source: `backend/hifishifter-kernel/src/vibrato.rs`

The persistence model of vibrato presets.

## Positioning

The backend **only stores pass-through data**: field semantics, value ranges and defaults are all
owned by the frontend (see `frontend/src/features/vibrato/`). This matches how
`UiSettings::custom_scale_presets` is handled: "which values are supported" is business knowledge,
and writing it twice would inevitably drift.

## Why loose fields instead of enums

The waveform "shape" and the "envelope curve" are string union types in the frontend, and the set
of values evolves between versions. They are kept as `String` with defaults here, so when a user
downgrades and runs an older version, unknown values are preserved verbatim instead of being
rejected by deserialization.

## Cycle waveform

`cycle` is a `serde_json::Value`: it is either parametric (`{ kind: "shape", shape, skew }`) or
sampled (`{ kind: "table", table }`). Using `Value` instead of a concrete struct lets the frontend
add new waveform kinds without a matching backend change.
