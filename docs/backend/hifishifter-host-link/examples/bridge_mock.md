# bridge_mock.rs

Source: `backend/hifishifter-host-link/examples/bridge_mock.rs`

**Reference producer**: a fake host that needs no DAW, used to run the whole handoff end to end.

It writes a workspace (two clips, embedded sine PCM), then watches `edits.hfsedit`: as soon as the file
appears it "accepts" it and writes the result into `status.hfslink`.

Run:

```text
cargo run -p hifishifter-host-link --example bridge_mock -- <workspace directory>
```

## Why it exists

1. **A reference implementation for third-party host extensions.** The contract is files, so a
   runnable sample is clearer than a paragraph of text: the old pipe contract required implementers
   to write a Windows named-pipe server (`windows-sys` FFI, SDDL, heartbeat, token); here they only
   write files.
2. **This repository has no non-ARA host.** That gap has always existed ("real-machine acceptance not
   done: there is no non-ARA host to run in this repository"). With this, the consumer side (open /
   edit / commit / read status) can be verified end to end without depending on a DAW.

## Baseline

The baseline is computed by the producer: in a bridge implementation this is "what I will compare
with". The bridge has no kernel projection function, so it sends a projection of the same structure
computed from the timeline itself; a real third-party implementation fills it by its own field
knowledge.

## `respond`

Answers one edit and writes the answer into `status.hfslink`.

Why an identity mismatch is reported separately: `link_id` is "which handoff is this". Merging an edit
that belongs to another workspace would paste the curves the user drew in one project onto another, so
it must be an explicit refusal.

Why "success" is written too: in the pipe era "commit succeeded" existed only in the reply of that
connection, and once the user closed the App they could never find out whether the commit had
succeeded.
