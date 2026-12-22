# workspace.rs

Source: `backend/hifishifter-host-link/src/workspace.rs`

Reading and writing the workspace directory.

## One handoff is a set of files

The producer writes `manifest.hfslink` (last: its appearance means the outbound leg is complete), and
the consumer writes `edits.hfsedit` (visible after an atomic rename as well). The two sides **write
different files**, so no lock, negotiation or token is needed. This is the most important discipline
here: any change in which "both sides write the same file" brings the concurrency problem back.

## Why audio is WAV and the manifest is JSON

The manifest is the **contract** and human readability is valuable; audio is **data**, the largest and
with no reason to be read. Putting an f32 array into JSON inflates the size three to four times and
requires buffering it all in one parse, which is the origin of the 64 MiB limit of the pipe era. WAV
32-bit float is already implemented upstream and has been bitten before (`host_pcm::load_pcm_file`:
**the sample rate in the WAV header wins over the declared value**); the same discipline is used here.

## Why the digest covers **samples** and not file bytes

Covering file bytes only proves "the file was not swapped"; covering samples proves the **decoded
audio** is the one we wrote, so encoder/decoder bugs are caught too. It also has a practical benefit:
the same audio in different encodings has the same digest, so it is **naturally deduplicated**:
sources unchanged since the last export are not rewritten. This matches the kernel's existing
`host_pcm` discipline (which covers `sample_rate + channels + the bit pattern of every sample`).

## `TEMP_SEQUENCE`

The in-process atomic sequence number of temporary file names.

Why it is needed: the millisecond timestamp in the temporary name collides within the same
millisecond. Two threads (the producer may write the manifest and the status concurrently) calling
`File::create` on the same temporary file make the second create truncate what the other is writing,
and what finally gets renamed out may be "half a manifest + half a status". The sequence makes every
temporary name unique and removes the collision (`Relaxed` is enough: only uniqueness is needed, no
cross-thread ordering visibility).

## `TEMP_SWEEP_AGE`

The age threshold of the `.tmp` sweep.

Why one hour: a temporary file being written lives only a few minutes (it is renamed right after the
write), and the margin avoids deleting a file that **another process** is writing right now (writers
of one workspace are made exclusive by the open mark, but read-only consumers may coexist with a
writer).

## `Workspace`

It is **only a path**: it holds no handle, caches no content and does not assume the other side is
alive. This is exactly the line between a handoff and a link: after the producer process exits, the
value is still valid.

### `Workspace::looks_like_workspace`

Why only the manifest is checked: the consumer must be able to say "this is not a workspace" when the
user drags in an ordinary directory, instead of reporting a downstream parse error.
`manifest.hfslink` is the completion marker of the outbound leg, so it must be the one checked.

### `Workspace::edit_stamp_ms`

Last-modified time of the edit payload (milliseconds); the producer uses it to decide "is there a new
edit".

Why mtime and not polling a whole directory: the producer's actor loop wakes a few times a second, and
one `metadata` call on a known path is the cheapest "is there anything new" criterion.

### `Workspace::write_audio`

Writes one source audio into the workspace and returns the relative path and the content digest.

Why named by content: on re-export, unchanged sources hit the existing file and skip the write, so
"changing one clip in the host re-exports the whole project" drops from O(all audio) to O(changes).

Why the digest includes `key`: the file name `source-{digest}.wav` is **byte-identical** with the
naming of the kernel's `host_pcm::materialize`, so the consumer can use this directory directly as the
materialisation target, and `matches_authorized_pcm` hits on name and header and skips the write.
**Import therefore copies no audio any more.**

Why this consistency must be pinned: once the two namings diverge, every import leaves one more file of
the same size on the user's disk (never reclaimed). The **byte order** of the digest is therefore part
of the contract, see [`audio_digest`].

### `Workspace::read_audio`

Reads and **verifies** one source audio.

Why verification is required: paths are mutable. Between the host finishing the write and the consumer
reading, the file may be overwritten by something else (temp directory cleanup, user action). Without
the digest check, "reading some other audio" is silent and would be stored in the project as the user's
edit, the hardest class of failure to trace.

### `Workspace::read_audio_bounded`

A read with a size limit: the import side passes in the PCM memory budget, and an oversized file brings
**not one byte into memory**.

Why before reading: the manifest is untrusted input (a workspace may come from a downloaded zip) and
the file `file` points at may be of any size. The earlier implementation did `fs::read` on the whole
file and decoded it into f32 planes, so the byte budget (the same family as
[`crate::MAX_HOST_PCM_BYTES`]) took effect at the admission layer only **after everything was read**. A
malicious/corrupt manifest pointing `sources[].file` at a huge file could eat all process memory before
any check happened. The stat-ed file size is the cheapest defence.

Why the declared byte count of the manifest is compared first: `bytes` is the file size written by the
producer; a mismatch means the file was replaced/truncated (the digest check would catch it later, but
only after reading the whole file). Comparing sizes first saves the read that must fail.

### `Workspace::resolve` / `resolve_source`

`resolve` turns a relative path of the manifest into an absolute one; an absolute path is returned
unchanged (used by `extern`). `resolve_source` is the resolution used when reading sources: absolute
paths stay (`extern` is part of the design), but **relative paths** must not contain `..`.

Why relative paths are judged separately: the workspace directory is opened by the user from disk (it
may come from a downloaded zip) and `file` in the manifest is written entirely by the producer. A
`../../../Users/x/.ssh/id_rsa` would be joined by `root.join()` to a place outside the workspace;
what is read in is nominally "audio", but connecting an arbitrary path into the project should not be a
default capability. The absolute-path case is **deliberate** (the host may reference sources outside
the workspace), so no pretence is made of blocking it; only the obvious error "relative path escapes the
root" is stopped.

### `Workspace::sweep_temp_dir`

Sweeps orphan temporary files left in `.tmp` by mtime.

Why it is needed: [`Self::write_bytes_atomic`] writes a temporary file and then renames; a process
killed between the two (host crash, power loss) leaves an orphan, and the rename-failure path only
deletes its own. `write_audio` goes through a **full-size WAV**, so one crash may leave hundreds of MB,
and repeated crashes keep piling up in the user's workspace. A file renamed successfully never shows up
here, so the sweep's only targets are crash leftovers.

### `Workspace::write_bytes_atomic`

Writes a temporary file first, then renames.

Why the target cannot be written directly: the other side may be reading it. To a reader half a file is
an input that "looks legal and decodes to half an object", while JSON that cannot be parsed is at least
an **explicit failure**, better than reading half of the data. A rename inside one directory is atomic,
so a reader sees either the old or the new one.

The data is flushed to disk before the rename: a rename is a metadata operation, and renaming without
flushing the data may leave an empty new file after a power loss.

## `workspaces_under`

Scans the first-level subdirectories of a root directory and returns the workspaces among them.

Why "scan" and not "heartbeat": in the pipe era every instance rewrote a JSON file in the discovery
directory every second, and a record read might even be a 15 second ghost left by a crashed process. A
workspace **needs no heartbeat**: it is a fact on disk, "last update time" is answered by the manifest's
`created_unix_ms`, and "is the host still there" is answered by `updated_unix_ms` of `status.hfslink`;
both are **information**, no longer a **precondition of availability**.

## `default_root`

The default workspace root (user visible, backup-able, copyable).

Why not `%TEMP%`: in the pipe era sources were unpacked to a temporary directory and deleted with the
session. A workspace is a user asset: it must outlive the host, be referenced by `Save As`, and be
copied to another machine.

## `OpenMark` / `WorkspaceLock`

`OpenMark` is the content of the open mark, used only to tell the user **who** already has it open.
`WorkspaceLock` is the mark held while a workspace is open; on `Drop` it deletes **the copy it wrote
itself**.

Why the content is compared before release: the mark may have been taken over (the original holder was
killed and another window claimed it after the mark expired). Unconditional deletion would delete the
**taker's** mark too, so both windows would believe they hold it. The mark is one's own only when the
current content equals exactly what one wrote.

### `Workspace::acquire_open_mark`

Takes the open mark.

Why "exclusive create" and not a lock-file protocol: both sides are local processes and `create_new` is
an atomic "who comes first". Mark expiry (process killed, power loss) is judged by **age** and not by
whether the pid is alive: that needs platform-specific code, and a "same pid under another
user/sandbox" would give wrong answers. The default life of 12 hours is long enough to avoid false
judgement and long enough for the user to take over.

Verify before deleting, never delete unconditionally: a race. Two processes read the same expired mark;
after A deletes the old and creates a new one, if B deleted unconditionally it would delete **the new
mark A just wrote**, then B's `create_new` succeeds, and two windows "own" the same workspace
exclusively, each writing `edits.hfsedit` without knowing the other exists. Re-read before deleting:
the content must still be **the same** expired mark we observed; if it changed, go back to the loop,
where `create_new` of attempt 1 fails with `AlreadyExists` and honestly reports "someone got there
first".

## `audio_digest`

Audio content digest: covers the source key, sample rate, channel count and **the bit pattern of every
sample**.

Why it covers samples and not file bytes: see the module notes above (consistent with the kernel's
`host_pcm` discipline, which also covers `persistent_id + sample rate + channel count + the bit pattern
of every sample`).

Why the byte order of the digest is a contract: its output is the file name. The consumer's
materialisation target is this directory and it skips writing by hitting on the file name, so the feed
order must be **byte-identical** with the fingerprint calculation in
`host_pcm::materialize_with_byte_limit`: `persistent_id`, `sample_rate` (u32 LE), `planes.len()`
(**u64** LE), then every sample in plane order (f32 LE). Changing any of them makes every import copy
one more audio file.

## `encode_wav` / `decode_wav`

Why compare before converting: `as u16` is a silent truncation, and 65536 channels would be folded to
0. If the check came after the conversion and someone changed or deleted the check, an out-of-range
value would travel on with a false identity; pinning the upper bound first makes the conversion always
meaningful.

Why trust the header and not the declared value: the same discipline as `host_pcm::load_pcm_file`: the
file header is a **fact** left by whoever wrote the audio, while `sample_rate` in the manifest is a
**declaration** that may have been left unsynchronised. When the two conflict, the one that matches the
sample count is the header.
