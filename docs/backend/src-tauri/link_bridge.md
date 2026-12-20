# link_bridge.rs

Source: `backend/src-tauri/src/link_bridge.rs`

The receiving side of the host link: open a workspace and write edits back.

## Difference from the pipe-era "connection"

The old implementation had to connect to a live instance: `ara_list_instances` scanned a
heartbeat directory, `ara_connect` took two round trips (hello + snapshot), the session
lived only in memory, and disconnecting lost everything. Now only a directory is needed.
It may have just been exported by the host or may be a week old; for the receiver there is
no difference. So there is no "online/offline", only "open" and "submit".

## Audio is no longer copied

The old implementation decoded host PCM into a per-session temporary directory that was
deleted together with the session. The workspace's `audio/*.wav` files are already the
materialised form (content addressed, verifiable), so the `materialize` target directory
is the workspace's own audio directory: file name and content both hit, and not a single
byte is rewritten (see `host_pcm::matches_authorized_pcm`). This removed the temporary
directory, `owned_dirs`, and the reverse table that swapped private WAV paths back to host
identities at submit time, because the write-back payload no longer carries paths.

## Geometry ownership check lives on the producer side

The consumer only hands back, unchanged, what the host geometry looked like when it opened
the workspace ([`hifishifter_host_link::EditManifest::host_geometry`]); the producer does
the comparison. The consumer's own live state (background fake-stereo fold scan, waveform
and pitch backfills all write it) can therefore never break the check, and the
process-wide global switch that used to suppress those background subsystems was deleted.

## `list_workspaces`

Why "refresh instances" is no longer needed: workspaces live on disk and do not come and
go with the host process. The list is one directory scan, with no heartbeat, no ghost
records and no "is the plugin window open".

A single unreadable directory must not fail the whole list: the user should see "something
is there but unreadable" rather than "nothing".

## `open`

- The in-flight fake-stereo fold scan is invalidated: clip/take ids are reused between
  sessions, and an old project's fold result landing on the freshly imported host timeline
  would rewrite `take.channel_mode`, a host-owned field.
- When another window already holds the workspace the open mark fails. This is not a data
  error, but two windows writing `edits.hfsedit` would let the later submit overwrite the
  earlier one. The message states it plainly and lets the user decide.
- The admission policy is decided by the **source**; `prepare_import` picks it by
  `source_kind`.
- The geometry baseline is computed by the producer and stored in the manifest; the
  consumer sends it back unchanged. Recomputing it would turn any float-normalisation
  difference into a false drift (see `LinkManifest::host_geometry`).
- The timeline version must be read while holding the lock; see the calling convention of
  `AppState::timeline_payload`.

## `prepare_import`

The pure-data part of an import: read audio, drop clips without audio, admission checks,
materialise. It is separate because it does not touch `AppState` and can be unit tested,
and this is the layer where mistakes are most likely (source state, admission policy,
digest verification).

1. Sources with audio are read and their digest is verified byte for byte (the
   workspace's `read_audio_bounded` does this). A digest mismatch is a hard failure, never
   "read it anyway", otherwise some other audio would be stored as the user's edit.
   Each source carries a size limit and the loop accumulates decoded bytes. The budget
   check in `sanitize_host_timeline` (`max_bytes`) used to run after everything was read:
   a malicious or corrupt manifest pointing `sources[].file` at a huge file could read it
   fully into memory and decode it into f32 planes before any check, with no cap across
   sources. Now the file size rejects an oversized source before reading, and the decoded
   byte count rejects accumulated overflow inside the loop, so the budget acts on the read
   path instead of being an after-the-fact audit.
2. Sources whose audio is missing: the clips referencing them cannot come in this time.
   They are not dropped silently: `SanitizeReport` carries clip ids and reasons so the
   panel can say what did not come in (the old implementation reported only a count the
   user could not act on). Keeping the geometry and leaving only the audio slot empty was
   rejected: the render pipeline would have to accept "declared but audioless" clips, but
   today it has only "has source" and "no-source placeholder", and the latter is the path
   used for reverse isolation. This is a deliberate boundary recorded in the plan.
3. Admission checks (same rules as the plugin side).
4. Materialise into the workspace's own audio directory. The files there are already the
   same audio (content addressed; the name carries persistent_id + sample rate + channels
   + every sample), so `materialize` hits and skips the write. "Import" therefore copies no
   audio and needs no temporary directory deleted with the session.
   ARA also uses `Materialize` rather than `Reject`: reverse isolation is a need of the
   plugin-side render path; the receiver gets a direction the host already expressed and
   hands it to downstream consumers.

## `submit`

Writes the current parameter edits as `edits.hfsedit` and tries its best to get the answer
on the spot. When the host is open the user expects feedback from one click, so after
writing the state file is polled briefly (the host-side actor runs one round per 100 ms at
most). An answer is reported as is; without one it says "submitted, waiting for the host"
instead of pretending success.

Why the bridge lock is taken in three stages: the old code held the bridge lock across
`write_edit` plus 20 x 100 ms state polls (up to 2 s), serialising concurrent refresh /
release behind it. Now the lock only covers reading the fields needed to build the edit;
file IO and polling happen outside it; finally the lock is taken briefly to record the
receipt in the session.

## `refresh`

Re-reads the workspace manifest (after the host changed something). Local parameter edits
are kept: the host edits geometry, the user edits curves. When the geometry is reimported
the track parameters that **still exist on the new timeline** are carried over, so the user
does not lose every curve because a clip was moved in the host. What cannot be carried
(the track is gone) is reported.

Carrying user edits back marks the project dirty: the `open()` inside refresh already
reset the project to a clean default state, so the carried parameter curves and track
gain/mute/solo are content **not yet submitted to the host**. Without the dirty flag the
"unsaved changes" prompt would not appear on window close and the carried edits would be
lost silently on exit. This matches `submit` (dirty is cleared only after the host accepts).
Carrying nothing (host project identical to the local one) does not set dirty.

The number of carried edits is reported because a reimport rebuilds the timeline and the
user's main fear is "are my curves gone"; the count is a fact and more reliable than making
the user count.

## Project fingerprint

Why it exists separately: the save path also asks "did the content change after the
snapshot", but saving is itself what changes name/path. Including those two fields would
make a just-finished save always "look changed", and dirty could never be cleared. The
fields here correspond one to one to what the project file actually writes (same readings
as the snapshot build in `commands::project`); when fields are added or removed both
places must change together.
