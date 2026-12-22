# host_pcm.rs

Source: `backend/hifishifter-kernel/src/editor/host_pcm.rs`

Private analysis copies of host PCM. It writes only into the directory the caller provides and
never reads a host ID as a file.

## `ReversePolicy`

Two policies are needed because the two call paths mean different things by "reversed":

- In the **standalone app**, a reversed clip is legal project content (import and export both
  support it). Meeting one in this path means the data or the caller is wrong, so a hard failure
  is right and exposes it immediately.
- In the **ARA plugin**, reverse is an existing state of the **host** (REAPER `SOURCE SECTION
  MODE` / negative `PLAYRATE`); the user did nothing wrong. ARA does not provide reversed PCM, so
  the plugin cannot render correct reversed content. But "one clip is reversed" must not escalate
  to "the whole plugin will not open". So the plugin **isolates**: that clip is not materialized
  (no source; the UI shows it as host-handled) and the rest proceeds.

### `ReversePolicy::Materialize`

Why the plugin uses this branch rather than `Isolate`: isolation is the safe choice of "show a
placeholder rather than render forward PCM as reversed content", at the cost that reversed clips
**can never be rendered**. Once the seeding layer has flipped ARA's **mirrored window back to
forward** according to host facts (`project_host_take_facts_locked`), the kernel's reverse
consumption math (`clip_playback_window_sec` reverse windowing plus `reverse_*`) produces the
correct reversed content by itself. The materialized **forward** WAV is then the correct input,
and isolating would make it missing. Analysis also depends on it (analysis reads the full forward
source; mirroring happens at assembly time).

## `MAX_HOST_PCM_BYTES`

Why it is no longer 512 MiB: that number dates from when the payload had to cross a 64 MiB IPC
frame. It guarded **transport**, not disk. Once the workspace handoff writes audio to disk files,
the only thing to guard against is "one import eats all memory", not "can this fit through the
pipe". 16 GiB is kept as a sanity line.

## Sample-rate gate in `materialize_impl`

Why it no longer restricts to 44.1/48k: it keeps **one criterion** with the read gate in
`render/source.rs`. That side is already opened to 8k..=384k (host projects and material may be
88.2/96/176.4/192k); the reason is written in its comments: reading is offline and both
downstream stages resample. If this side still accepted only 44.1/48k, a file could be "read in,
`publish`ed, and then the whole session fails in `materialize`", so one 96 kHz source would stop
the plugin from opening. Diverging criteria were the real defect.

## T-C2: per-clip degradation when PCM is missing

The old contract was "any clip whose source is not in this call's `sources` fails the whole
snapshot". Its only consumer (the plugin workspace snapshot) could only work around it by
clearing all source-less clips beforehand. The cost: "does this round have PCM" directly decided
"does this round have identity", so a single revoked access turned every clip into a placeholder.
Now the clips lacking a source have no source **only** in this snapshot (the UI renders
placeholders) and everything else proceeds as usual. One log line is emitted, without interrupting
the flow: this is "not read this round", not "these clips are broken".

## Takes without a source

A take without a source is not "missing PCM". MIDI takes (and host-side placeholder takes) have no
audio source: their content is in `midi_take`, and PCM is unrelated to them.

The old implementation used `ok_or("missing host PCM")?` and treated "no source" as fatal, while
the first pass already explicitly treated `None` as "placeholder, not missing PCM". The diverging
criteria meant that a single MIDI clip in the timeline made the whole
`materialize_with_byte_limit` return `Err`. `ensure_loaded` then failed, and every
session-dependent command (parameter frames, pitch, waveform, selection, editing) reported
`missing host PCM`, so **audio clips died too**. All 42 `missing host PCM` entries in the field
log came from that line.

## `load_pcm_file`

Why the digest must be validated: the path is **mutable**. Between the host finishing the write
and the receiver reading, that file can be overwritten by something else (temp-directory cleanup,
user action). Without validation, **other audio** would be silently stored in the project as the
user's edit, which is the hardest class of fault to trace. So a digest mismatch is **rejected**,
never "read anyway".

Why only 32-bit float WAV: the contract fixes it as the single form. One format means one
criterion, with no decoding branch to maintain for "some host's container". Converting to forward
float WAV on the host side is a one-liner, and reverse and similar cases need the host to render
forward first (contract section 6.9).

## `matches_authorized_pcm`

Why it no longer compares sample by sample: the cache file name `source-{blake3}.wav` already
encodes the **entire authorized content** (persistent_id + sample rate + channel count + the bit
pattern of every sample). When the content changes the name changes, so the old file is never
chosen. Reading the whole WAV back sample by sample would only re-derive the same fact, at the
cost of a full I/O + decode; on a long project every import would re-read the whole song.

What is checked now: the header (rate / channels / bit depth / float format) + frame count +
**the last sample is readable**. Truncation and format damage are still found and trigger an
atomic rebuild (`materialize`'s tmp + rename), while a random bit flip inside the payload is no
longer detected. The file name is the content token; this trade-off is deliberate.
