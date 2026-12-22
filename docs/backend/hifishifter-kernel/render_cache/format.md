# format.rs

Source: `backend/hifishifter-kernel/src/render_cache/format.rs`

The `.hsrc` render-cache file format: encoding, decoding and verification.

## Why a custom container instead of WAV

- A render entry can carry two stems (main PCM plus breath noise). WAV would need two files, so a
  hit on the main entry means opening a second file, and read/write atomicity is worse.
- The cache must carry metadata (key hash, project identity, pipeline fingerprint, take id) for
  second-level verification; putting these into custom WAV chunks is more awkward.
- The format is fixed f32 little endian, so reads and writes are plain memory copies with no
  encode/decode cost.

## Layout (little endian)

```text
offset  len  field
0       4    magic          = b"HSRC"
4       2    format_version
6       1    kind           (0=rendered, 1=tension, 2=noise)
7       1    flags          (bit0=has second stem, bit1=has take id)
8       4    sample_rate
12      4    frames         (mono frame count)
16      1    stems          (1..=2)
17      7    reserved
24      8    param_hash     (raw key hash, guards against mismatches)
32      8    project_id     (project identity hash, 0=unknown)
40      4    pipeline_version
44      4    header_len     (includes take id, for forward compatibility)
48      8    payload_bytes
56      4    checksum       (truncated blake3 of the payload)
60      2    take_id_len
62      2    reserved2
64      ..   take_id (UTF-8)
..      ..   payload: stems x frames x 2 x f32 LE
```

## `EntryKind::DeprecatedTension`

Deprecated: the HiFiGAN tension post-processing variant. Tension moved into a mel-domain
operation inside the vocoder (see `audio/rd_tension.rs`), so no separate cache variant is needed;
the tension curve now takes part in the render key hash together with the `Rendered` entry
(`hifigan_tension`).

The discriminant is kept as a placeholder: on disk `1` used to be the tension variant. Deleting
the variant would make `from_u8(1)` an "unknown kind", and old cache files (which may linger for
months) would be treated as corrupt instead of silently ignored. With the placeholder, old files
still parse but are never written again; `from_u8` returns `None` and readers treat it as "no such
cache".

## `read_entry` size check

The payload-size check against `max_payload_bytes` must run before any allocation. A header that
declares a payload larger than the file itself is necessarily corrupt (bit rot, half-written
file, or crafted), and the checksum cannot save it: the checksum covers the payload, and at this
point not a single payload byte has been read.
