# config/settings/timeline_snap.rs

Source: `backend/hifishifter-kernel/src/config/settings/timeline_snap.rs`

## `TimelineSnapSettings::valid_grid`

Why the grid whitelist is public: the standalone app's `normalize_grid_size` and the plugin's
validation of the same name each used to copy the list, and editing one place would make the
accepted values diverge: a grid settable in one form would be silently reset to `1/4` in the
other. This is the only list.

## `reaper_midi_import_pitch_source`

Why the default is `true`: the most common use of a MIDI item in REAPER is a reference line
for vocals (covering the pitch curve); switching it to `false` would silently change how
existing projects open. Users who want "just a piece of MIDI content" untick the source in the
clip's context menu, and they do **not** need to choose again because source and content can
now both hold.

A legacy value in `legacy_reaper_midi_import_role` migrates as: `"midi_take"` => no source;
anything else (including hand-broken values) => source. A broken value counts as "is a
source" because the default is `true`, and treating it as `false` would silently change how
all old projects open.
