# facts.rs

Source: `backend/hifishifter-plugin/src/host/facts.rs`

The **single** projection of host facts onto timeline clips (invariant I-1).

## Why there must be only one place

Host facts (item position / length / rate, direction, loop source, channel mode, mute, gain) used
to be written part by part by four or five functions: `present_host_inventory` wrote position and
length of the editor timeline, `project_host_item_geometry_locked` wrote them for the render
timeline, `project_host_take_facts_locked` wrote only direction / loop / channel, and
`display_item_gain` only the item gain. **Every new field had to be remembered in two places, and
missing one is completely silent at compile time.**

That is the structural cause of a field report: `Clip::playback_rate` was never written by any host
projection, so "stretch an item in REAPER" **did not exist** inside the plugin: the layout key did
not change, the line was not reassembled and the renderer's F0 mapping stayed. The user saw a
dashed line that would not move and heard audio synthesised at the old rate.

Now only [`HostFacts::project`] can write these fields into a clip (a static gate,
`scripts/checks/check-host-projection.py`, pins this). Adding a field means editing one place.

## Why the rate is written per take

`Clip::playback_rate` is the **flat projection of the active take**, computed by
`Clip::normalize_takes` from `clip_playback_rate x take.playback_rate`. The host's `D_PLAYRATE` is
the **effective rate** (item stretch and take rate are the same knob in REAPER), so before writing
into the take layer it must be divided by the clip-layer rate. Writing only the flat field would be
overwritten by the next `normalize_takes`, and writing both would multiply the rate **twice**.

## `ProjectScope`

The two timelines carry exactly the same field set (that is why this module exists). The scope only
differs in call time and reader: the editor timeline serves display and parameter geometry, the
render timeline serves audio. The parameter is kept so call sites are self-explanatory, not to let
two branches write different fields.

## `HostFacts`

A frozen copy rather than a borrow: callers (`present_host_inventory` /
`project_host_take_facts_locked`) iterate `&mut timeline.clips` while also reading `ui_tracks`.
Holding the `ui_tracks` lock while writing the timeline violates the existing lock order (see the
hierarchy in `document.rs`), and the fields are a few `f64`/`bool`, so cloning is cheaper than
risking the lock.

## `HostFacts::project`

Direction / loop source / channel mode are written only to the active take (`item.geometry` is the
fact of the take bound to this instance; writing inactive takes would pollute their geometry).
Materialisation is required because `clip.playback_rate` / `reversed` / `loop_enabled` are the flat
projection of the active take, and every render reader (`render/input.rs`, layout key,
`pitch_analysis`) reads the flat fields; writing only the take layer changes a copy nobody reads.

## `write_item_gain`

Writes only the item layer, never `clip.gain` (active take projection) and never `takes[].gain`. The
host already applied `D_VOL` on the item, so multiplying again would apply the same knob twice;
writing the item value into the take projection would let the next `sync_take_from_flat` overwrite
the take layer with the item value, silently losing the user's take volume.
