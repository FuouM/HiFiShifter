# timeline_clipboard.rs

Source: `backend/src-tauri/src/commands/timeline_clipboard.rs`

Native cross-process timeline clipboard commands. The `OBJECT_FORMAT` slot is the app's only
logical clipboard: timeline Clips and param-line payloads overwrite each other (last copy wins),
each reader parses only its own format, and a parse failure always means "nothing to paste"
(details go to the log). The caller then shows the uniform "clipboard is empty" hint and continues
with the REAPER fallback; there is no cross-type discrimination.

## `schedule_dyn_orig_for_roots`

Why export needs it: the pitch-envelope "unrecognized frame fill" uses the per-frame level to
decide whether a long gap is audible (interpolate over silence, hold over audible parts).
`dyn_orig` is `#[serde(skip)]` derived data that only has a value once assembled, and the engine
assembles it only when "the track has drawn dyn / the dynamics panel is open". In a pure-pitch
project the export side would therefore always see "unknown" and conservatively hold every long
gap. This helper runs one assembly: if it succeeds it is used, otherwise the result is still hold
(the degraded path is identical to having no energy channel).

Why it must be called BEFORE `state.timeline.lock()`: `maybe_schedule_dyn_orig` takes the timeline
lock itself (see `dyn_analysis.rs`), so calling it under the lock self-deadlocks; it is the same
rule as `commands/params.rs`.

Why a short lock first: root track ids can only be resolved from the live timeline. Between this
"lock, read ids, unlock" and the actual export there is no wait: both happen inside one
synchronous command, so a user edit cannot slip in. Even if one did, the worst case is an energy
criterion that is one frame-scale change older than the curve, which only makes a silent span that
should interpolate hold instead; it never produces a wrong value.

## `read_fragment`

The format is checked before talking about "parse failure": the slot may hold two kinds of JSON
that are not this module's business, namely a param-line payload and the host item clipboard
written by the plugin (ARA/VST3 form, `format: "hifishifter-host-items-2"`). Forcing their bytes
into the msgpack decoder only gives `invalid type: integer 123, expected struct ProjectFragment`
(123 is the first byte of `{`). That is not an error but asking the wrong question: the user sees
an extra "payload unusable" log line per paste while the UI behaves normally (the caller falls
back to REAPER media).

## `is_plugin_host_clip_payload`

Why the standalone process must recognize it: the plugin and the standalone app share one system
clipboard, and copying a Clip in the plugin then pasting in the standalone app is a perfectly
normal sequence. The plugin writes JSON (`format` + `version` + `kind`, see
`host/reaper/clipboard.rs`) while the app's timeline clipboard is msgpack `ProjectFragment`; they
are different payloads and must not parse each other. Once recognized, the normal "no content of
this kind" path applies.

## `has_timeline_clipboard`

It answers from this process's cache while the clipboard sequence number is unchanged. This avoids
the frontend's 2-second availability poll reopening the system clipboard every time: opening it is
a global exclusive operation that widens the race window with clipboard managers, RDP, other
applications and even copy/cut writes, which is one source of random Clip copy/cut failures.

## Tests

`a_plugin_host_clipboard_payload_is_recognized_not_decoded` is a regression test: copying a Clip
in the plugin and pasting in the standalone app is normal, but pushing the `{` byte into the
msgpack decoder yields `invalid type: integer 123, expected struct ProjectFragment`, and the user
sees one extra "payload unusable" log line per paste while the UI looks fine.
