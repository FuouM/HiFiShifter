# media.rs

Source: `backend/hifishifter-plugin/src/host/reaper/media.rs`

Official REAPER media creation API: the host creates the item/take/source, while PCM and regions
still wait for the real ARA readback authorization.

## `PCM_Source_BuildPeaks`

Peaks are built on the source, not on the item. The peak file belongs to the source and the item is
just one user of it. The item route (`Main_OnCommand(40047)`) requires selecting the item first, and
"change the user's selection and change it back" is meddling in front of the user; when a
source-level entry exists it must be used.

## `SetActiveTake` (optional)

Without it the whole media creation chain must still work (old host / future rename); the cost is
only that the imported take may not be the active take. The self-check log states that explicitly,
no silent degradation.

## `PCM_Source_BuildPeaks` entry (optional)

Without it import still works, but the waveform appears only whenever the host feels like it,
which was the on-site problem being fixed. When absent, fall back to the host action `Item: Build
peaks for selected items` (see `host_action`); only when neither exists degrade explicitly.

## `NativeHost::direct_track_target` (take -> item -> track)

Under take FX `parent(1)` is not guaranteed to be the item's host track (it can even be `null`,
see plan E0), while manifest scope and folder depth need a real track. The only reliable source is
the edge `GetMediaItemTake_Item` -> `GetMediaItem_Track`. Under track FX `parent(1)` stays: it is
the instance's direct parent, stronger than any derivation.

## Inserting a track

`after_track_order` is the anchor's `IP_TRACKNUMBER` (1-based): the new track lands after it. A
missing or out-of-range anchor always falls back to the project end: a failed "add track" click is
the worst experience, while "insert at the end" is always a legal, understandable result.
`IP_TRACKNUMBER` is 1-based and the `InsertTrackInProject` idx is 0-based with the new track taking
that idx, so "after the track with IP_TRACKNUMBER = N" is `idx = N`.

The insert is wrapped by the re-entry guard because it changes the project's track set and the
host's ARA document is rebuilt (region reassignment / `beginEditing`): a much heavier re-entry than
a field write.

## Wrapping the file picker

The host picker is modal: it runs in its own message loop and may pump pending events (ARA
callbacks included). The guard tells those callbacks they run inside a host call; otherwise they
would wait on the prepare worker from within the modal loop and hang the picker with them.

## The whole import is guarded

The import does four re-entrant things in a row in the host: create source, item, take, then
`UpdateItem` + `UpdateArrange`. The on-site hang was here: the final `UpdateArrange` synchronously
triggers ARA `endEditing`, and that callback waited 2 s on the prepare worker. The guard must cover
the whole import, otherwise callbacks triggered by the earlier steps would wait just the same.

The take name (`P_NAME`) is read before the path moves into a CString: on site "the take is empty"
was observed, and an unnamed take is a blank row in the host's take list, indistinguishable from
"audio not attached".

## Post-write self-check of the take

On site "the item was created but the take is empty" was observed. The earlier log proved only the
**item** GUID, while the audio is attached to the **take**, whose state was never read, so "import
failed" and "take not filled" could only be guessed. The three steps turn the take into readable
facts: which take is active, what its name is, and whether `P_SOURCE` is the pointer just handed
over.

`SetActiveTake` is also called because a new item has one take, but "exists" is not "active": host
read paths for a take (render, state chunk, copy) use the active take, and if not set it may point
elsewhere (or be empty), looking like "item present, audio absent".

A failed self-check means this import is broken on the host side. Delete it (the `Drop` of
`CreatedItem` does) so no "item that looks fine but has no audio" remnant stays, which is exactly
what users saw.

## Peak build `mode`

`mode = 0` builds only if missing (official; 1 forces a rebuild). The imported source was just taken
over by the host and normally has no peaks in cache, so 0 is equivalent to "build", and when they
already exist it does nothing: retrying the same import twice never recomputes a tens-of-MB
`.reapeaks` for nothing.

## `HostTrackTarget::kick_peaks`

Rules that must hold:

1. **Never kick inside another host call.** REAPER's peak jobs run in its own peak worker during
   **idle** time; requesting one from within a host callback uses that idle round up, which was the
   cause of "item created but waveform blank until the window is switched". So the first thing is
   to read `in_host_call()` and refuse when true: the enforcer of this invariant is the function
   itself, not the caller's memory.
2. **Kick each item once** (`NativeHost::peaks_kicked` remembers the latest few). A repeat request
   is harmless, but the contract "one `[import] peaks` line per import" would be distorted by
   retries.
3. **A missing item is not an error.** The user undoing / deleting the item is a normal operation:
   return quietly; only "API present but call failed" deserves an error.

The call is guarded this time because it is a **new** host call (the import one ended long ago);
the guard only does timing and stall registration, since peak building just queues a short job
inside the host.

## `HostTrackTarget::imported_take`

`GetActiveTake` is installed only with `SplitApi` (a bundle complete only "when writing is
possible"), while peaks do not depend on write-back: when reading the manifest the host only needs
to hand over a take. So the take is picked in two levels, "active take -> first take": a new item
has one take, and the first is it.

## `HostTrackTarget::imported_item`

By GUID instead of "the pointer just created": after `import_audio` returns, ownership of the item
is in the host's hands; hitting a raw pointer across that "return" assumes the host never rebuilt
it. The GUID is the identity the host issued, and finding the object by it is the only way that does
not depend on time.

## `HostTrackTarget::report_peaks`

The capability is invisible: whether peaks were built shows in the UI only on the next frame, which
may never come (the host queued no job). Without this line "no waveform after import" can only be
guessed: cache directory, broken source, or never requested.
