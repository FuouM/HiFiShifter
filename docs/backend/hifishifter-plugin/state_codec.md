# state_codec.rs

Source: `backend/hifishifter-plugin/src/state_codec.rs`

Container of the plug-in state payload: an `HFS5` header plus deflate.

## Why a binary container

The old payload was bare JSON: in a curve array with 5 ms frames every sample was written as
`-1.0` / `0.0` (4-5 bytes per sample), so 19,300 samples x 3 curves = 251 KB, and **all of
them were default values**. The size should depend only on the amount of user editing, never
on the project length. After deflate the same payload usually compresses below 2 KB, which
removes "how long is the project" from the size entirely.

## Why the bare JSON read path is kept

v4 and earlier archives are bare JSON. These are not "users to stay compatible with" but
**project files already written**: if they cannot be read, the user opens a project and all
parameters are gone. Reading old and writing new is the only correct shape of a one-way
migration.

## Container layout

```text
HFS5 | flags:u8 | uncompressed_len:u32le | payload
```

`flags` has two values: `0` = the payload is bare JSON (small payloads are not compressed),
`1` = the payload is deflate. Any other value means "this payload was not written by this
build"; report it explicitly instead of guessing.

## `STATE_MAGIC`

The container magic. The reading side accepts only it, or old JSON whose first byte is `{`.

## `MAX_EDITS_BYTES`

Hard limit of one state payload (**after decompression**). Why it must exist: the deflate
ratio has no upper bound; a 100 KB input can inflate to 100 MB. Without a limit a corrupt (or
malicious) project file could make the plug-in allocate arbitrary memory during restore. 4 MiB
is twice the headroom of "a 10-minute project plus ten thousand user pitch points".

## `COMPRESS_THRESHOLD`

Payloads shorter than this are stored as bare JSON: an extra deflate header would only make
them larger.

## `decode`

Two kinds of input: the `HFS5` container written by this build, and bare JSON of v4 and
earlier. Everything else is an error: "not understood" must be an actionable message and must
not be silently treated as an empty state (that would wipe the user's edits).

## `decode_container`

Why `take(expected + 1)`: the decompression limit must take effect while **reading**, not be
checked after inflating; otherwise the bomb has already filled the memory.

## `decode_component_state_json`

Test helper: parses **any** host-visible state byte block into the JSON document of
`EditState`. The component state may be an `HFSSTATE` container (when there is a Capture
manifest) or bare `EditState` bytes (when there is no Capture data, see the comment of
`encode_state`). Both layers must be stripped.

Why it is not `#[cfg(test)]`: the caller is `editor::session::tests`, which is compiled under
the `test-support` feature; the test build of the shell (`hifishifter-vst3`) enables that
feature, and then the plug-in crate itself is not `cfg(test)`. Both sides must use the same
criterion, otherwise in a build with "feature on, cfg off" this function vanishes (E0425).
