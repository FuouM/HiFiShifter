# state/model/plugin_musical.rs

Source: `backend/hifishifter-kernel/src/state/model/plugin_musical.rs`

## `UiSettings::plugin_musical_context`

Why it must exist: REAPER **has no project key concept** (`hifishifter-kernel/src/interchange/reaper/import.rs`
states that all scales follow the project scale), so the scale can only be a HiFiShifter own
user setting. The plugin's `ProjectState` is per ARA document and **never persisted**; without
storing it here, the scale the user chose in the plugin would reset on project change or
restart.

It is not an optional preference: HiFiShifter's pitch snapping, degree rendering and the
**render cache key** (`scale-signature` in `render_key.rs`) are all anchored to the scale; a
lost scale breaks render results and cache keys together.

BPM and time signature are **not here**: the host provides them (`render::transport` reads
them from the VST3 process context) as a read-only host authority, and persisting them would
create a second writer.

## `PluginMusicalContext::scale_points`

Why only the scale axis is stored: of the three axes of the Tempo Map, BPM and time signature
are **host authority** (`render::transport` reads them from the VST3 process context, the
plugin does not write them); only the scale is HiFiShifter's own. Storing the whole Tempo Map
would create a second BPM writer. Why not reuse `TempoPointData`: it carries `bpm` /
`numerator` / `denominator`, three host-authority fields, and reusing it would admit "the
plugin stores a copy of host truth". `PluginScalePoint` has the same shape as `TempoScaleData` but
none of the host-authority fields.
