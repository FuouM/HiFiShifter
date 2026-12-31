# config/ui_settings.rs

Source: `backend/hifishifter-kernel/src/config/ui_settings.rs`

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

## `UiSettings::command_palette_recent`

Recently used commands of the app-wide command palette, at most 8 ids. They are strings and not an enum
because a command that a later version removes must disappear quietly instead of failing the whole
config. The backend removes empty and repeated ids; the frontend filters unknown ones, because the
command table is there.

## `UiSettings::pitch_midi_export_*`

The last options of the pitch-curve MIDI export dialog. They are user preferences, not project
data. An unknown segmentation mode becomes `auto` and a blank path means none; the frontend checks
both too.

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
