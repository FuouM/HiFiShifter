# config.rs

Source: `backend/hifishifter-kernel/src/config.rs`

Serializable application configuration persisted to `app_config.json`: UI settings, window
state, export / backup / render-cache / recording settings, and the process-wide effective
values derived from them. Recurring design rules across these modules:

- **Pass-through storage.** For settings whose validity belongs to the frontend, the backend
  only stores them and does not validate enum values; validating twice would write the
  business knowledge "which values are supported" in two places (see `param_axis_units`).
- **Why a field must exist in `UiSettings`.** `save_ui_settings` is "read-modify-write the
  whole config file": it deserializes the merged JSON into `UiSettings` and writes it back.
  A field missing from the struct is **silently dropped** on every frontend save, and the user
  sees "the setting reverts after restart" with no log line saying so.
- **Strings instead of enums for hand-editable values.** A typo in a hand-edited config must
  not fail the whole `UiSettings` load (that would reset the user's other settings too); such
  fields are normalized back to their defaults instead.

## Module layout

`config.rs` only declares the submodules and re-exports their public items, so
`crate::config::X` paths are stable. One page per source file:

- `config/ui_settings.rs`: `UiSettings`, its defaults and normalization
  ([page](config/ui_settings.md)).
- `config/settings/*.rs`: the sub-structs with their `normalized()` and migrations:
  [timeline_snap](config/settings/timeline_snap.md), [search](config/settings/search.md),
  [file_browser](config/settings/file_browser.md), [midi_editor](config/settings/midi_editor.md),
  [export](config/settings/export.md), [auto_backup](config/settings/auto_backup.md),
  [render_cache](config/settings/render_cache.md),
  [channel_import](config/settings/channel_import.md). `silence.rs` and `recording.rs` have no page.
- `config/process_policy.rs`: the process-wide cells ([page](config/process_policy.md)).
- `UiSettings::plugin_musical_context`: its type `PluginMusicalContext` lives in
  `state/model/plugin_musical.rs` ([page](state/model/plugin_musical.md)).
- `config/store.rs`: `AppConfig`, load / save / update and the file lock ([page](config/store.md)).
- `config/window_state.rs`: window geometry (no page); `config/defaults.rs`: shared serde
  default helpers (no page).
