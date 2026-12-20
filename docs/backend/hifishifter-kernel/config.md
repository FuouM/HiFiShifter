# config.rs

Source: `backend/hifishifter-kernel/src/config.rs`

Serializable application configuration persisted to `app_config.json`: UI settings, window
state, export / backup / render-cache / recording settings, and the process-wide effective
values derived from them. Recurring design rules in this file:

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

## `SearchSettings`

Why "master switch + mode" are two fields: "I want to turn it off" and "I want to tighten it"
are two different things. One three-state enum would make them interfere: moving the
strictness from fuzzy back to smart would switch the feature on again although the user had
turned it off. With two fields the master switch decides "does the feature exist" and the
mode decides "how wide is the match".

Why `mode` is a string and not an enum: a hand-broken value (`"offf"`) must be normalized back
to the default; a failed enum deserialization would reset the **whole** `UiSettings` and wipe
the user's other settings. Validity is enforced by the frontend (same strategy as
`param_axis_units`).

## `FileBrowserViewSettings` and `FolderImportSettings`

Fields correspond one to one to `features/fileBrowser/fileBrowserViewOptions.ts` and
`features/fileBrowser/folderImportOptions.ts` (same names after camelCase serialization).
Validity is enforced by the frontend's `normalizeFileBrowserViewOptions` /
`normalizeFolderImportOptions`; the backend only stores them, otherwise "which values are
supported" would be written twice, the reason explained at `param_axis_units`.

`FolderImportSettings::default` is hand-written and not derived: a derived one would give
`mode` an empty string and `create_folder_tracks` a `false`, inconsistent with the frontend
defaults, and for an old user upgrading without this entry the backend default would mean
"layout unknown, no track groups". The default mode matches
`DEFAULT_FOLDER_IMPORT_OPTIONS.mode` in the frontend: it is the only mode where
`createFolderTracks` takes effect, so the defaults must be self-consistent.

## `MidiEditorSettings`

The MIDI editor's own grid / snap / default settings slice. The field table is decided by the
frontend `features/midiEditor/settings.ts`, and the two sides are aligned by the gate
`G-SETTINGS-PERSISTED` (same names after camelCase serialization). Same division of labour as
`TimelineSnapSettings`: the backend only stores, and validity is enforced by the frontend's
`normalizeMidiEditorSettings`; a second validation here would write the knowledge "which
grids are supported" twice.

Why `extra` must exist: this layer is **pass-through storage**. When the frontend adds a field
and the backend forgets to, without a fallback the field is silently dropped at the **next
save**; the user sees "the setting is gone after restart" and no log says so (plan section
0.5: 15 of 24 fields were lost this way once).

Why independent fields instead of reusing `snap_enabled` / `grid_size`: timeline snapping
serves clip edges and the cursor, MIDI snapping serves note starts and ends; the usual
divisions differ (timeline 1/4, MIDI 1/16) and so does the object acted on. Sharing one would
make "change the whole project grid to line notes up to 1/16" the only path.

## `MidiEditorSettings::audition_while_editing`

Why one field: drawing and dragging are two granularities of one action, answering the same
question, "do I want to hear the content while I change it". Two fields would give an editor
that is "half audible" with nothing in the UI explaining why (see the frontend
`MidiEditorSettings`).

## `MidiEditorSettings::lanes`

The controller **lane stack**. `None` = the field is not in the config (new install / old
version), so the frontend can use its own factory lane stack; `Some` = the user built one and
it is stored back unchanged. **No default is written** on purpose: the backend does not know
the internal shape of a lane stack and has no standing to decide "which lanes are the
default".

## `MidiEditorSettings::note_labels`

Why a four-valued enum (`none` / `channel` / `length` / `both`) instead of two booleans:
"channel number" and "length" are written at the right end of the same note, and two booleans
make four states, two of which need the user to remember which switch maps to which number.
An enum turns the four states into four **names**.

## `MidiEditorSettings::ruler_unit`

Why MIDI has its own copy: the piano roll grid is **musical** durations (sixteenth notes, bar
lines) while the project's main unit defaults to seconds; "cells are bars, ticks are seconds"
on one ruler is two coordinate systems.

## `MidiEditorSettings::palette_recent`

Why a string array and not an enum: it is read and written across versions. After a command is
removed, that entry in an old config must **quietly disappear** instead of failing the whole
config deserialization. Filtering happens on read (frontend `midiCommandPaletteModel`).

## `MidiEditorSettings::extra`

Fields the frontend added that the backend does not know yet are **kept unchanged**; see the
type notes: this is the only guarantee that the next added field is not lost again.

## `UiSettings::midi_editor`

Why the field must be here: see the rule at the top of this page; after the user changes MIDI
snapping and reopens, it would go back to default.

## `UiSettings::playhead_time_placement`

Why `Option` and not a string with a default: "the field is absent" and "the user chose auto"
are two different things. The former migrates from the old boolean (track header / auto), the
latter is an explicit user decision. Filling the gap with a default would quietly move the
readout of every existing user from the track header to the status bar. For the same reason an
**invalid** value is normalized to `None` and not `"auto"`: dirty data must not change a
user's existing choice.

## `UiSettings::auto_scroll_mode`

`"scroll"` (continuous follow, default) / `"page"` (page flip when going out of range). The
field must be here (see the rule at the top): otherwise the mode silently resets after reopen
and the symptom is "settings occasionally lost", very hard to reproduce. The frontend has its
own normalization (`normalizeAutoScrollMode`): the two have different duties, this one guards
disk and the plugin form, that one guards the step that hydrates Redux; if either side is
missing, dirty values survive the "save once and read back" round trip.

## `UiSettings::show_clip_pitch_overlay`

Draws every clip's own source pitch reference line in pitch mode (a view-menu switch). It
complements `pv.orig` (the single-valued synthesis baseline of the root track group): when
clips overlap or a pitch reference block covers them, only this can still express "each
clip's original pitch". Pure display switch, not stored in the project.

## `UiSettings::reaper_auto_take_pitch_write`

"Auto write take pitch": whether **every edit of a pitch parameter** in the plugin is
automatically written as a REAPER take pitch envelope (`D_PITCH` zeroed, `PITCHENV` replaced
as a whole, the same command as the manual conversion).

Why default off: it is the only switch in this repository that rewrites host project data
when the user has **clicked nothing**. The boundary of automation can only be drawn by the
user: off by default, effective only when switched on explicitly; while off, not a byte of the
host is touched and no to-do is kept (so that switching it on does not back-fill historical
edits).

Why the host is not checked here: the field is pure storage. Only REAPER can express take
pitch (on other hosts the capability bit `takePitchBridge` is always false and consumers
short-circuit themselves); putting a host check in the config layer would make "what is this
value" depend on "who reads it".

Why consumers read the process-wide copy and not this field: it is read by the session actor
heartbeat every 100 ms, and `UiSettings` has dozens of fields (including several `Value`s and
`Vec`s); see `reaper_auto_take_pitch_write()`.

## `UiSettings::param_axis_units`

Display unit of the vertical axis (parameter id -> `"ratio"` / `"db"`), meaningful only for
linear amplitude-ratio parameters such as volume / dynamics (`1x = 0 dB`): one value can be
read as a ratio or as dB and the user picks the reading. An empty map = all ratios (legacy
behaviour).

Validity is enforced by the frontend (`normalizeParamAxisUnits`) and the backend only stores
it; a second validation would write "which parameters are supported" in two places.
`param_axis_directions` (parameter id -> `"left-bottom"` / `"left-top"`, currently pan only,
frontend `normalizePanAxisDirections`) follows the same convention.

## `UiSettings::search`, `file_browser`, `folder_import`

Why the fields must be here: `save_ui_settings` is "read-modify-write the whole config file",
and the merged JSON is deserialized into `UiSettings` before it is written. Without the field
the frontend would drop `ui.search` (and likewise the other two) silently on every save, and
the user would see the setting back to default after reopen.

`file_browser_favorites` is a separate field and not part of `file_browser`: the latter is
"how the view is drawn", the former "where the user often goes"; their reasons to change and
validation rules differ (an enum under a whitelist versus arbitrary paths).

## `UiSettings::ripple_enabled` / `ripple_mode`

Why `Option<bool>` and not `bool`: it explicitly expresses "this key does not exist in the
file", which is exactly the shape of an old config. The old version squeezed switch and
direction into one three-valued string `rippleMode` (off / track / all). With
`#[serde(default)] bool`, "the user turned it off" and "the key is absent" would merge: an old
config with `rippleMode: "track"` (the user had it **on**) would be read as off, and after the
upgrade the user would find ripple editing off though they changed nothing. `None` stands for
the latter and `normalize_ripple_mode` infers it to `Some`, from then on always `Some`.

`ripple_mode` is the direction: `track` (edited track only, default) / `all` (all tracks). It
used to be three-valued (including `off`) with switch and direction squeezed together;
`normalize_ripple_mode` migrates old values (`off` -> off + by track). The engine reads the
folded "switch x direction" result, see `commands/timeline.rs::ripple_settings`.

## `UiSettings::ort_device_key`

The selected DirectML adapter, as a **stable PCI identity** `vendor:device` (e.g.
`4318:9634`), not a DXGI index: the index belongs to **this process** and on hybrid-GPU
laptops varies per process. Measured within the same minute, the standalone app process
enumerated `RTX 3050 = 1 / Intel UHD = 0` while the VEGAS plugin process enumerated
`RTX 3050 = 0 / Intel UHD = 1`, so a persisted `1` was the discrete GPU in the app and the
integrated GPU in the plugin: one setting, two pieces of hardware. In the plugin the 47.6 s
smoke probe did not return within 10 s on the integrated GPU and the whole DirectML path was
disabled, while the app finished in 420 ms. With the PCI identity the choice is independent of
enumeration order, and `vocoder_ort_session::dml_device_index_for_key` converts it to a local
index inside each process. `None` = automatic (the adapter with the most dedicated video
memory).

## `UiSettings::unvoiced_pitch_policy`

Fill policy for **unrecognized frames** (consonants, breaths, silence) in the take pitch
envelope: `"zero"` | `"hold"` | `"bridge"` | `"dry"`, default `"bridge"`; semantics in
`crate::pitch_bridge::UnvoicedFill`. The host envelope is a **continuous control signal**:
writing the per-frame "no pitch in this frame" as an explicit 0 point makes the host's
pitch-shifter pull the ratio from +12 to 0 and back to +12 at every consonant.

Why a string and not a serde enum: the config is hand-editable text and a typo must not fail
the whole settings load (same convention as `ExportSettings`). Parsing goes through
`UnvoicedFill::from_name` and invalid values fall back to `bridge`.

## `default_unvoiced_pitch_policy`

Why default `bridge`: it is the compromise of "interpolate short gaps + hold long audible
gaps": it removes the ratio jump at consonants without inventing an intermediate pitch nobody
drew inside a long breath. The other three levels depend on material and algorithm and are
A/B-tested through this setting or `HIFISHIFTER_TAKE_PITCH_UNVOICED` without recompiling. The
name comes from the enum itself (`as_name`) rather than a hand-written string: the default has
a single source.

## `UiSettings::notebook`, `dock`, `pen_input`

**The backend only stores them**: field semantics, validity and defaults are enforced by the
frontend (`components/layout/notebook/notebookSettings.ts` `normalizeNotebookSettings`;
`features/dock/dockSettings.ts` `normalizeDockSettings` with `dockSchema.ts`
`normalizeDockLayout`; `services/api/settings.ts` `DEFAULT_PEN_INPUT_SETTINGS` and
`normalizePenInputSettings`), for the same reason as `param_axis_units`: "which values are
supported" is business knowledge, and writing it twice drifts.

`serde_json::Value` instead of a concrete struct has a practical benefit: when the frontend
adds a field the backend need not change a struct, and when the user downgrades to an older
version unknown fields are kept unchanged. The dock layout schema also adds and removes
fields repeatedly as features evolve, and a strong type would trigger backend changes and
migration code each time while the only consumer is the frontend. `pen_input` is a batch of
pure frontend hand-feel parameters that will be added and removed repeatedly during device
testing.

Note: `"dock"` and `"penInput"` MUST be in the deep-merge whitelist of
`commands/ui_settings.rs`, otherwise a partial write of "behaviour options only" (or "only
pressure") wipes the remaining sub-keys (for `dock`, the whole `layout` key).

## `UiSettings::dock_plugin`

The plugin form's dock layout (**same shape** as `dock`, but the two do not interfere).

Why separate: the plugin window minimum is 640x400 while the standalone app is full screen. To
make the plugin usable the user must collapse panels and drag splitters to extreme ratios; if
that layout shared one field with the app, the next app start on 2560x1440 would restore a
layout tuned for a small viewport, and vice versa: the two forms would overwrite each other's
layout and neither could keep one.

Why a new field and not a mode sub-key of `dock`: the value of `dock` is a flat object
(behaviour options flat plus one `layout`) read and written by the frontend by field name;
adding a sub-key level would change two frontend thunks and the deep-merge semantics, while a
new top-level field only needs the frontend to pick the name by `hostMode()`.

Criterion: **settings whose correct value depends on how many pixels the window has are split
by mode; those that depend on who the user is are shared** (locale / shortcuts / theme /
device choice stay shared).

## `UiSettings::dock_mobile`

The mobile form's dock layout (**same shape** as `dock` / `dock_plugin`, the three do not
interfere).

Why a third slot: mobile is not a "smaller desktop". On 390x844 opening the file browser
leaves only 134 px for the timeline (the measured minimum usable width is 684 px), so users
close all panels and keep one tab group. That layout is "one panel left" on the desktop and "6
panels all closed" in the plugin, neither of which the user wants. One slot per form, none
overwriting another.

The criterion is the same as `dock_plugin`. It also MUST be in
`editor::settings::DEEP_MERGE_KEYS`, otherwise a partial save of "one behaviour switch" wipes
the whole `layout` key.

## `UiSettings::plugin_musical_context`

Why it must exist: REAPER **has no project key concept** (`src-tauri/src/import/reaper_import.rs`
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

## `LOOP_NEW_CLIPS_DEFAULT`

The process-wide effective value of "enable looping for new audio blocks" (default true). It
is synchronized by `commands::ui_settings::get_ui_settings` / `save_ui_settings` on load and
save, for creation points that cannot reach `AppState` (`TimelineState::add_clip`, importers,
old-project migration).

## `REAPER_AUTO_TAKE_PITCH_WRITE`

Process-wide effective value of "auto write take pitch" (default off), synchronized by
`ui_settings_apply::apply` on load and save, like `SYNC_EDITS_ACROSS_TAKES` /
`CHANNEL_IMPORT_POLICY`.

Why consumers cannot read `UiSettings` directly: the consumer is the **session actor
heartbeat** (one round every 100 ms), and cloning the whole settings each round just to read
one boolean is out of all proportion (same reason as the automatic import of
`REAPER_AUTO_TAKE_PITCH`).

## `CHANNEL_IMPORT_POLICY`

Process-wide effective value of the import channel policy (default "smart conversion"),
synchronized by `commands::ui_settings` on load and save for creation points that cannot
reach `AppState`, like `LOOP_NEW_CLIPS_DEFAULT` / `SYNC_EDITS_ACROSS_TAKES`.

## `UNVOICED_PITCH_POLICY`

Process-wide effective value of the unvoiced-frame fill policy (default `bridge`), delivered
by `ui_settings_apply::apply` and read at the export boundary
(`pitch_editing::take_pitch_fill_policy`). The plugin and the standalone app share one
`app_config.json`, so this single cell decides the export behaviour of both sides, with no
second mechanism.

## `set_unvoiced_pitch_policy`

**Lenient parsing**, invalid values fall back to the default. Why no dedup and no report of a
failed validation: it is a plain assignment costing nothing, while an inconsistency such as
"the config says `dry` but export runs `bridge`" has no other signal to expose it.

## `channel_policy_test_guard`

Test-only: serializes every test that rewrites **process-wide settings** (import channel
policy, loop default, sync edits across takes ...). They are process-level singletons and
`cargo test` runs cases in parallel; one case setting `off` while another relies on `smart`
would fail randomly. Every test touching these globals must take this lock.

Why not `#[cfg(test)]`: the app side has tests too (such as `project_tests.rs`) that need it
and run in **another crate's test build**, where the kernel's `#[cfg(test)]` is invisible. It
is only a lock, and a few dozen bytes of static in a release build is not worth a
conditional-compilation branch.

## `ExportSettings`

Remembers the output directory and file name settings of the different export types in the
export window. Newly added format / encoding fields follow this file's convention of storing
enum values as strings (such as `"wav"`, `"tpdf"`), parsed leniently by `from_name` in
`crate::encode`; invalid values fall back to the default so a hand edit cannot break the whole
load.

## `AutoBackupSettings`

- `save_on_save_enabled`: on manual save / save as, rotate the target file into a backup copy
  before saving.
- `timed_backup_enabled`: whether timed backup is enabled.
- `timed_backup_interval_sec`: timed backup check interval (seconds).
- `timed_backup_path_template`: backup target path template with placeholders and time
  formats.

## `RenderCacheSettings`

The render cache writes the synthesis result of a whole clip (including the breath stem) to
disk by content hash, so "reopen the project" no longer re-synthesizes unchanged clips. Every
item corresponds to one adjustable item of the management panel; capacity and age are clamped
by `normalized()` so corrupted config values cannot run the cache away.

### `RenderCacheSettings::min_clip_secs`

Clips shorter than this are not persisted (seconds; **0 = no lower bound, factory default**).

Duration is not a proxy for render cost. The cost is dominated by the **fixed** stages of
model inference / decoding / resampling and is almost independent of clip length (measured:
a 0.2 s clip 158 ms, a 0.45 s clip 203 ms, 3x the duration for 1.3x the time), while storage
cost is linear in duration. So a "filter by seconds" rule removes exactly the most
cost-effective class: short clips return about 2.3 times the render time per KB of long ones.

This criterion shipped historically as `0.5`, which made 175 of the 465 clips (37.6%) of one
project impossible to persist, re-synthesized on every open, while they were worth only about
9.8 MB in total. It is now off and kept as an optional gate for users who explicitly want it;
what really prevents degeneration is [`RenderCacheSettings::min_entry_kb`] (the byte lower
bound).

### `RenderCacheSettings::min_entry_kb`

Entries smaller than this are not persisted (KB; 0 = unlimited, factory 4 KB). Bytes are the
right variable for admission: it maps directly to "is this product worth a file". 4 KB is
about 10 ms of 48 kHz stereo f32 and only blocks degenerate entries such as empty or
single-frame ones.

### `RenderCacheSettings::export_reuse_enabled`

When off, export always renders by itself (as before reuse was introduced). It is a setting
and not only an environment variable so users can compare "reuse / re-render" products in the
management panel and roll back with one click.

### `RenderCacheSettings::policy_version`

Admission policy version (a migration marker, not user-facing). `0` (default) = a config
shipped in the era of the "0.5 s duration lower bound". After the upgrade to byte-based
admission, `AppConfig::migrated` resets a `min_clip_secs` that **exactly equals the old
default** to 0 and sets this field to 2, so the 0.5 in existing users' `app_config.json` does
not lock the hit rate forever. The version is persisted with `save_ui_settings`: even if the
user later sets the duration back to 0.5 explicitly, it is not reset again (migration only
recognizes configs that still hold the old default).

### `default_render_cache_write_mode`

Factory default is "write only when the project is saved" (`manual`).

Why not `immediate`: render products are tens to hundreds of MB, and "write on render
completion" turns every audition or fine-tune into a large file write although the user has
not asked to keep anything, only to tune. Tying the write to the explicit intent of "save the
project" matches the cost the user expects; people who want earlier archiving can set
`immediate` explicitly.

Only the factory default changes: users with an explicit value in `app_config.json` are not
affected. The frontend `DEFAULT_RENDER_CACHE_SETTINGS` MUST stay consistent with this function
(the factory value exists twice because the frontend must show settings before the backend
answers).

### `RenderCacheSettings::migrate_admission_policy`

Idempotent; only called at the **config read boundary** (see `AppConfig::migrated`). After the
factory default changed from "0.5 s duration lower bound" to "4 KB byte lower bound", existing
users' `app_config.json` still says `minClipSecs: 0.5` (the old default serialized, not a user
choice). Without migration their hit rate would stay at the old behaviour forever.

Only configs that **exactly equal the old default** are reset: users who deliberately set
another value are unaffected, and the direction is safe too: it only makes more clips
persisted and never produces wrong audio.

Must not go into `normalized()`: that is a value-clamping function run on every read and
write, and putting it there would repeatedly clear a user's later explicit choice of 0.5. This
migration only looks at the version number and takes effect once. The byte lower bound needs
no migration: an old config simply lacks the field and serde's
`default = "default_render_cache_min_entry_kb"` fills the factory value (resetting on 0 here
would overwrite an explicit user setting of 0 = no lower bound).

## `ChannelImportPolicy`

Policy for channel handling at media import (persisted as `ui.channelImportPolicy` in
`app_config.json`).

Background: a true-stereo source makes the whole processor chain run twice per channel during
rendering, doubling the time. A lot of "vocal" material is really mono content mixed into two
channels (both channels sample-by-sample identical); folded to mono it sounds the same and
costs half the time.

**Scope is only new takes with "no channel authority"**: media import, `add_clip`,
VocalShifter import, and take upgrade of v4 and older projects. REAPER import/export carries
`CHANMODE` and never goes through this policy (see the module notes of
`import::channel_policy`).

### `ChannelImportPolicy::tolerance`

Per-sample absolute difference tolerance (covers the quantization noise of lossy encoding),
normalized to `[0, 1]` (0 = identical sample by sample, 1 = full scale, shown as a percentage
0 to 100% in the UI).

Default 1e-2 (1%, about -40 dBFS): after decoding, lossy encoding (especially the M/S
quantization residue of mp3 joint stereo) already carries differences of that order between
left and right, and a tolerance that is too strict classifies a lot of material whose content
is actually identical as true stereo (missed folding). The decision is "any sample exceeding
it means true stereo", so a looser value only folds material that is **almost mono** (a
difference below -40 dB has no audible panning anyway) and never folds true stereo wrongly,
whose differences are several orders of magnitude larger.

### `ChannelImportPolicy::mono_target_mode`

Conversion target: 2 = mix to mono (default) / 3 = left only / 4 = right only. For fake stereo
L == R, so `(L+R)/2 == L == R` is equivalent sample by sample; the default is 2 because the
semantics are more honest and, for **within-tolerance** near-fake stereo, mixing is more
faithful than discarding a channel (the quantization noise of the two channels partly cancels).

### `ChannelImportPolicy::tolerance_version`

Migration marker for the tolerance default (not user-facing). `0` (default) = a config shipped
in the era of "tolerance 0.1%". After decoding, lossy encoding (especially mp3 joint stereo M/S
residue) already carries differences of about 1% between left and right, and 0.1% classifies a
lot of material whose content is actually identical as true stereo (missed folding). The read
boundary raises a tolerance that **exactly equals the old default** to the new default, so the
`0.001` in existing `app_config.json` files does not lock the miss forever.

The version is persisted with saving (deep merge in `DEEP_MERGE_KEYS` preserves it): even if
the user later sets the tolerance back to 0.1% explicitly, it is not reset again, because
migration only recognizes configs that still hold the old default.

### `default_detect_tolerance`

Single source of truth: the detection module defines the default tolerance and the policy
layer only references it, to avoid two places each keeping a literal that drifts silently
(which already happened once for the "non-finite fallback").

### `ChannelImportPolicy::normalized`

The tolerance is full scale = 1: 1% (default) blocks codec quantization noise and the upper
bound goes to 100% (= any difference counts as "fake stereo"), whose semantics are left to the
user. The migration marker is not "value clamping": it passes through unchanged, because
erasing it on every read and write would make the migration below re-decide again and a user's
explicit return to the old value could never stick.

### `ChannelImportPolicy::migrate_tolerance`

Idempotent; only called at the **config read boundary** (see `AppConfig::migrated`). After the
factory default rose from 0.1% (`1e-3`) to 1% (`1e-2`), existing users' `app_config.json`
still says `"tolerance": 0.001`, the old default serialized, not a user choice. Without
migration their misses would stay at the old behaviour forever (the left/right residue of lossy
encoding often reaches 1%, which 0.1% classifies as true stereo).

Only configs that **exactly equal the old default** are raised: users who deliberately set
another value are unaffected, and the direction is safe: it only folds more "almost mono"
material and never folds true stereo wrongly (whose differences are several orders of
magnitude above 1%).

Must not go into `normalized()`: that is the per-read/write clamping function, and putting it
there would repeatedly clear a user's later explicit return to 0.1%. This migration only
looks at the version number and takes effect once.

### `ChannelImportPolicy::for_explicit_scan`

Detection parameters for the **explicit** scan command (context menu "scan fake stereo and
convert"). `mode` is the **automatic** import policy: `off` = no automatic conversion,
`alwaysMono` = fold everything. The explicit command can use neither directly: `off` would
silently turn the command into a no-op (the user clicks and nothing happens), and `alwaysMono`
would fold **true stereo** indiscriminately, a destructive power a command called "scan fake
stereo" must not have.

So explicit commands always run with **detection** semantics, only reusing the user's tuned
window / tolerance / target mode; unconditional folding belongs to the "mix to mono" item of
the channel mode submenu.

### `ChannelImportPolicy::detect_options`

Parameters the decision module needs. The container decoding budget uses the **background
scan** flavour (`crate::stereo_detect::DEFAULT_CONTAINER_BUDGET_SEC`); an import path that
wants lower synchronous latency narrows it with `DetectOptions::with_container_budget_sec`.
The budget is part of the policy signature, so a conclusion from a short budget does not
displace one from a long budget.

## `default_ripple_mode`

Factory **direction** of ripple editing: by track. Why not "all tracks": in the old
three-valued cycle the state after "off" was "by track", which is the smallest scope users
expect when they turn the switch on; "all tracks" pushes every track at once, a larger action
that needs an explicit choice and should not be the default.

## `UiSettings::normalize_split_transition`

Historical naming: this function is no longer only about "split transition": it is the
**single entry of the whole `UiSettings` normalization** (`get_ui_settings` /
`save_ui_settings` / `ui_settings_snapshot`, three read paths, all call it); ripple mode, time
display, timeline snapping and auto-scroll mode are all settled here. A new field that needs
"clean on read" hangs at the end of the function and the 6 call sites stay as they are. The
name is kept because renaming would spread a purely mechanical change over the whole crate.

## `UiSettings::normalize_ripple_mode`

Normalizes ripple editing and migrates the old three-valued code to "switch + direction".

Migration rules:

- no `rippleEnabled` and `rippleMode` is `track` / `all` -> switch **on**, direction as is (in
  the old code these two values meant on);
- no `rippleEnabled` and `rippleMode` is `off` / an unknown value -> switch off, direction
  back to default;
- `rippleEnabled` present -> switch as is, the direction only gets value-range cleaning (an
  unknown value -> default direction and the switch goes **off**: a hand-broken config must
  not turn ripple editing on unexpectedly).

## `UiSettings::normalize_auto_scroll_mode`

The frontend has a normalization too (`normalizeAutoScrollMode`): the two have different
duties; this one guards disk and the plugin form, that one guards the step that hydrates Redux.
If either side is missing, dirty values survive the "save once and read back" round trip.

## `UiSettings::normalize_playhead_time_placement`

Why an invalid value becomes `None` and not the default: `None` means "this entry is absent",
on which the frontend takes the **old boolean migration**; rewriting an invalid value to
`"auto"` would let one hand-broken config move an old user's readout from the track header to
the status bar. Dirty data must not change a user's existing choice.

## `AppConfig::frontend_prefs`

Frontend preferences (the former `hifishifter.*` keys of `localStorage`).

Why an independent top-level field and not inside `ui`: the frontend reads and writes these
values only as strings and their shape is not constrained by `UiSettings`. Putting them in
`ui` would require a `BTreeMap` in `UiSettings`, while the merge whitelist of
`save_ui_settings` (`DEEP_MERGE_KEYS`) merges sub-keys per object, so a partial save of a few
keys would wipe the other preferences as a whole. An independent field keeps the two write
paths from interfering: `ui` is managed by `save_ui_settings`, this one only by the KV
commands.

Why they moved to the backend: they used to exist only in the WebView `localStorage`, and the
plugin window's WebView2 user data directory is a **per-process** temporary directory, lost
when REAPER exits (even "the last chosen language" could not be kept). In the config file
both forms share one copy, and the look and shortcuts the user tuned in the app take effect in
the plugin directly. The key names keep the original `hifishifter.*` strings, so migration
needs no mapping table and the keys seen in the browser can be matched directly.

## `AppConfig::migrated`

Config migration at the read boundary (idempotent). It lives here and not in
`RenderCacheSettings::normalized()`: the latter is the value-clamping function run on every
read and write, and a one-time migration inside it would keep overwriting a user's later
explicit choices. At `load_config` **every** reader (`get_ui_settings`, the baseline of
`save_ui_settings`, export/backup settings ...) sees the same migrated value, and the
migration result is persisted naturally with the next save.

## `CONFIG_WRITE`

In-process serialization lock of config read-modify-write. Every `save_*` is `load_config` ->
change **one** field -> write the whole back. When two callers interleave (Tauri commands run
on a thread pool, so concurrency exists inside one process), the later write loses the
earlier change, which users see as "the setting I just tuned changed back by itself".
Cross-process serialization is added by `acquire_config_file_lock`; both layers are needed.

## `acquire_config_file_lock`

Cross-process config write lock: an **exclusive file lock** on `app_config.json.lock` in the
config directory.

Why the in-process Mutex is not enough: the standalone app and a plugin inside a DAW are two
processes (the normal shape of the product), and when both read-modify-write at once the later
writer overwrites the fields the other just wrote with the snapshot from its own load: the
"occasional, unreproducible" setting-loss report. The file lock serializes the
read-modify-write of the two processes. The lock file lives in the same directory and follows
the same user config. The lock goes through `File::lock` (`LockFileEx` on Windows, `flock` on
unix) and adds no dependency; the lock file itself is never read or written and is only the
object the lock hangs on, it exists with the config directory and needs no cleanup.

Failure semantics: some file systems do not support locks (certain network volumes): log and
continue, degrading to behaviour without a cross-process lock instead of failing the settings
save outright.

## `update_config`

One read-modify-write inside the two serialization locks; every `save_*` goes through it and
none does its own `load_config`. The file lock is taken **before** the load and released when
the function returns, so another process's write cannot slip in between load and save. The
in-process Mutex stays outside: concurrent writes in one process need not each open a file
handle.

## `update_ui_settings_with`

One read-modify-write of the UI settings inside the two locks, returning the final value
written.

Why not "caller load -> merge -> `save_ui_settings`": the merge baseline (load) would then be
read **outside** the file lock, and the UI fields the plugin process saved in between would be
overwritten by this process's old snapshot, exactly the "occasional, unreproducible setting
loss" the file lock exists to remove. `f` receives the **current** `cfg.ui` inside the lock
(not the snapshot from when the caller started) and returns the value to write back; the
return value carries the final value back to the caller for the in-process cache and for
"what really changed this time" detection.

The closure of `update_config` is always called once, so `result` is always `Some`. The
fallback fails explicitly instead of falling back to `load_ui_settings`: the latter would drop
this patch entirely and still answer `ok: true` to the frontend (the user sees "saved" but the
value did not change), which is harder to diagnose than an error.
