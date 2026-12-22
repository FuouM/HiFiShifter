# sidecar.rs

Source: `backend/hifishifter-capture/src/sidecar.rs`

Capture audio persistence: sidecar files.

## Why not embed the audio in the component state

The payload of `IComponent::getState` is part of the host's saved data and is written into
every save, undo snapshot and template. The component state budget is 64 MiB
(`MAX_COMPONENT_STATE`), and 4 minutes of stereo at 96 kHz is already 184 MB, three times
the limit. **Even if it fit, it should not be put there**: stuffing hundreds of MB of audio
into the host's data makes the user's project file and undo history explode together.

So: **PCM goes to a sidecar file, and the component state carries only the manifest** (take
number, segment geometry, file path). The manifest is a few KB and hits no limit.

## File format

```text
magic     8 bytes  "HFSXFERC"
version   u32      = 3
hash      32 bytes BLAKE3 (sample content + rate + channels + frames; take_id does not take part)
segments  u32
per segment:
  origin   i64     project sample start
  rate     u32     sample rate
  channels u32
  frames   u64
  loop     i64     loop start (`i64::MIN` = non-loop segment)
  loop_end i64     loop end (v3+; `i64::MIN` = non-loop segment / unknown)
  coverage u32 pairs (start u32, end u32): frame ranges of the segment that were **really
           copied from host samples**
  samples  frames x channels x f32 (little endian, plane order)
digest    32 bytes BLAKE3 (covers everything above)
```

### Why a trailing digest

A truncated write (disk full, process killed) leaves a file that "looks legal but reads as
half a segment". Without a digest such a file would be loaded as complete audio, and the user
hears a cut-off recording with no warning. The digest turns "the file is incomplete" into an
explicit read failure.

### Why not WAV

The sidecar is passed only between the plugin and its own render pipeline and needs no
interoperability. WAV header fields (fmt chunk, block alignment, container bit depth) bring a
whole class of "written correctly but read wrongly" problems. This format has only a few
fields and is pinned by tests.

## Versions and backward compatibility

The current writer produces v3. v2 added the content hash and v3 added the loop region end
(`loop_end`). The reader accepts v1..=v3: v1 has no content hash (recomputed from PCM), v2 has
no `loop_end` (the projection groups by start and uses the largest segment end in a group as
the region end). Older files left by pre-reset builds have a different magic and are rejected
explicitly, with an actionable next step (delete or re-record): their geometry/coverage
semantics are incompatible with the current format, and a silent misreading is worse than an
error.

### Why only these three read paths

v1/v2 are the two shapes really distributed after the reset; earlier ones are temporary
formats on development machines with no second copy. Every extra read path needs another set
of "what was this field in the old version" branches, and those versions will never be
written again.

## `MAGIC`

The earlier `HFSXFER1` carried a `1` that had long disagreed with `VERSION` in the payload
(then 5): the version digit in the magic was a dead copy, and only the u32 in the payload was
parsed. Two sources of truth inevitably drift, so only one is kept. The magic still fills 8
bytes because `MAGIC.len()` takes part in the minimum-length check, 8 is a tidy word length,
and `&[u8; 8]` matches the old type (smallest change).

## `MAX_FRAMES`

`frames` is a u64 in the file. A corrupted or tampered file can make it 2^63, and "allocate
by the declared length" would be a certain OOM. The limit is 2 hours at 384 kHz.

## `default_dir`

The config directory roams or syncs with user settings, while this cache can be hundreds of
MB; putting it in a synced directory would burden the user's network and quota.

## `take_path`

The file name has a nonce rather than just `take-{id}` because `take_id` is a **per plugin
instance** counter: two different host projects each record their first take, both called
`take-1`, and they share one cache directory. Named only by number, the later one would
**overwrite** the earlier one: opening the first project would read the second project's
audio with no error.

It is not `{project id}-take-{id}` because the capture path **has no project identity at all**
(the host gives neither geometry nor the project path, which is why this path exists). A
one-off nonce per take needs no cross-layer plumbing and is stronger than a per-project
prefix: it even separates two instances of the same project.

## `take_nonce`

This crate has neither uuid nor rand as dependencies, and all that is needed is "monotonic
within a process, almost never colliding across processes". Process id + monotonic counter +
wall-clock nanoseconds is enough without a new dependency, the same trade-off as `link_id` in
`hifishifter-host-link`.

## `content_hash`

`take_id` is an instance-level counter reused across projects and sessions. Encoding it into
the content identity would make "the same PCM under a different take number" a new analysis
cache while "same take number, different content" would still hit the old cache. The content
identity must be determined only by sample content + sample rate + channel count + frame
count.

## `write_with_hash`

A temp file is written first and then renamed. Writing the target path directly leaves half a
file when the process is killed, and by name it already looks "complete". Rename is atomic, so
the disk holds either the old version or the complete new one, never an intermediate state.

When the coverage slots overflow, 0 ranges are written, which reads back as "the whole
segment counts as captured". See `Segment::coverage`: those zeros mean "we did not get the
samples", not "recorded silence".

## `read`

Error messages are actionable. After the format reset, developers still have old files on
their machines. A bare `unsupported version 5` only sends people to read code; this one says
"this was left by a pre-reset build" and gives the next step (delete or re-record).

The digest check happens **before any parsing**: trusting the content before verifying the
digest would let corrupted fields take part in parsing.

`loss` is always `First` on load: it describes "this segment relative to the previous one",
which is a diagnostic fact of **this capture**, not a property of the audio. There is no
previous segment to compare on load, and reporting `None` ("continuous") would make the UI
show a continuity guarantee that does not exist.

## `remove`

A sidecar is a **discardable capture cache**: the manifest is its only referrer, and a
deleted take no longer has any entry in the project. A copy in the recycle bin would never be
read by this application again and never expires. With one file per take (nonce in the name),
repeating "discard all recordings" would pile an unrecognisable mountain of audio garbage in
the user's system recycle bin that only manual cleanup could end.

A missing file is not a failure: the manifest stores an absolute path that may come from
another machine or may have been cleaned by the user. The target state is already reached,
and reporting an error again would only pollute the log.
