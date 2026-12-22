# component_state.rs

Source: `backend/hifishifter-plugin-core/src/component_state.rs`

The container format of the component state: edit state plus the Capture manifest.

## Why a container layer

A VST3 component state is an opaque byte block that the host only stores and returns
unchanged. It used to be exactly the output of `EditState::encode()`. If the Capture manifest
were simply appended to it, both directions would break: an old build reading a new block
would fail to parse it (`EditState::restore` would get an extra tail), and so would a new
build reading an old block.

A container with a magic number separates "this is this plugin's payload" from a bare
`EditState`. Without the magic number the whole block is treated as an `EditState`. That
branch is kept, but not for "compatibility with old versions": `decode` is also `EditState`'s
own decoding entry point, and bare byte blocks can still appear elsewhere.

## Format

```text
magic       8 bytes  "HFSSTATE"
version     u32      = 1
edits_len   u32
edits       edits_len bytes (output of `EditState::encode()`)
capture_len u32      (0 = no Capture manifest)
capture     capture_len bytes (manifest JSON)
cedits_len  u32      (0 = no Capture user edits)
cedits      cedits_len bytes (JSON of `CaptureEdits`)
```

## Why the version went back to 1 and there is no "v1 compatible" branch

v2 once kept a branch that judged by the remaining length, so it could read v1 (a shape
without the `capture_edits` segment). But the VST3 side was never distributed to any user, so
no host project contains such an old block. Keeping a branch for non-existent data, one that
misreads "truncated" as "no edits", has negative value, so the format was reset to a single
version here.

## Why the manifest is JSON and not binary

It is a few dozen to a few hundred bytes of metadata, and it needs to be readable by
diagnostic tools ("where is this take's sidecar" is the first question when investigating
"the recording is gone after restart"). A binary format would only buy writing one more
parser.

## `VERSION`

The container version: the first version after the reset, with all three segments (edits,
manifest, Capture user edits).

## `ComponentState::decode`

Why only one version is accepted: the format was reset (see above). A mismatch can only mean
one of two things: written by an older build (local leftovers), or by a newer build (the user
downgraded the app). Neither can be parsed in the current shape, so rejecting explicitly and
naming the direction is the actionable behaviour.

Why 0 is equivalent to "no manifest": `None` is encoded as a zero length. Telling an empty
manifest from no manifest has no semantic value; both mean this instance has no Capture data.

The third segment is the Capture user edits, length-prefixed, 0 meaning none. Why it no longer
judges "is this segment present" by the remaining length: that criterion only existed because
"a v1 payload ends here", and v1 disappeared with the format reset. Keeping it would only
misread truncation as "no edits", which is silent data loss, whereas an explicit error lets
the user switch back to the older build.
