# midi_import.rs

Source: `backend/hifishifter-kernel/src/editor/midi_import.rs`

MIDI import commands: parse, compute the frame window, write `pitch_edit`. Shared by the
standalone app and the ARA plugin.

## Why it lives in the kernel

The whole chain depends only on `TimelineState` and the pure functions of `crate::midi_import`;
it touches neither audio devices nor host write APIs. Writing it twice would put the same MIDI
file on different frames on the two sides, which is the same reason `midi_export` was moved into
the kernel.

## Why only one trait difference

There are only two host differences: who owns the clipboard MIDI payload cache, and who publishes
after the curve is written (the app pushes to the audio engine, the plugin only queues a
background render). The latter is already in `ParamHost::publish_timeline`, so only the former
needs adding here (`MidiImportHost::clipboard_midi`).

## Why there is no `import_midi_as_clip`

It would create a clip "with notes but no audio source", while the plugin timeline is a
**projection of the host manifest** (`workspace_timeline_locked` keeps only clips with an
allocated region). A local clip made from nothing in the plugin would be erased by the next host
sync. That is not "unimplemented", it is impossible. Writing into parameter curves, by contrast,
is entirely within the plugin's own authority.

## `midi_success`

Why success logging is separate: the whole chain used to share one `log::error!`, so "import
succeeded, wrote 1234 frames" was also a red ERROR in the log. Users judge "did something go
wrong" by colour and concluded "it fails every time". Success is narrative; only failure is an
alarm.

## `put_clipboard_midi`

Why not a HashMap: an earlier implementation used `HashMap::keys().next()` as "the oldest", but
that is only arbitrary order. On cache overflow it could evict the entry **just inserted**, and
the following `import_midi_*` immediately reported `midi_clipboard_guid_not_found`.

## `read_midi_clipboard_to_memory`

`midi_data` is the platform layer's read result. Any read failure folds into
`midi_clipboard_empty`, and the real cause goes only to the log. The frontend has just one
sentence for this error ("no MIDI on the clipboard"); exposing internal error codes would only
turn into technical information the user cannot act on.

## Plugin write path in `import_midi_to_pitch`

Under ARA, `params_by_root_track` is a derived cache of `(authority, baseline, geometry)`:
`accept_workspace_edits_with_groups` re-synthesizes it from the authority at the end. A write that
"only changes the display array" would be erased by the next synthesis: the user clicks import,
the notes flash in the UI, and then the curve reverts by itself (Step 4A.4). The standalone app
and Capture have no authority; their timeline **is** the authority, so they write the array and
publish as before.

Lock ordering: the authority path must not call `write_authority_frames` while holding the
timeline lock, because it takes the timeline lock again to push the undo checkpoint and refresh
the display (self-deadlock). The legacy path needs exactly the snapshot taken before the lock is
released. So both paths are decided before releasing the lock, and the authority path's undo
checkpoint is pushed outside the lock by `write_authority_frames`.

## `pitch_write_window`

Why `present` is computed from "is the value an edit" rather than "does it differ from before the
import": in `ParamAuthority::write_range`, `present == false` means "this frame returns to the
baseline" and it **does** cut the existing run on that frame. The curve computed by the import is
exactly what should be displayed after the import, so inside the window each frame is judged by
its own value: a real pitch means write, 0 (unset) means clear. The window itself is bounded by
the diff, so not a single run outside the window is touched.
