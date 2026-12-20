# take_env.rs

Source: `backend/hifishifter-plugin/src/host/reaper/take_env.rs`

A take's Pitch envelope object, read and written through the Envelope API instead of rewriting
the item chunk.

## Why this path must exist (measured on a real host, REAPER 7.85)

`SetItemStateChunk` always returns `false` for the item whose take FX hosts this plugin (ARA),
even for an unchanged write-back (`isundo`, an undo block, changing one byte: all three return
false). The same chunk writes back fine on an item without this plugin's take FX, and also after
the plugin is set offline. Conclusion: the host does not allow rebuilding this item's FX chain
while the ARA instance is online.

Under take FX placement the item whose envelope must change is exactly the item hosting this
plugin, so any chunk-based write-back necessarily fails there. The on-site symptom was
`[pitch] auto take-pitch write failed: REAPER rejected the item state`.

The **Envelope API is not subject to this limit** (same machine): the envelope returned by
`GetTakeEnvelopeByName` can be replaced whole with `SetEnvelopeStateChunk`, it succeeds with the
plugin online, the written points are readable immediately, and an empty block makes the host
delete the whole envelope. Therefore:

- **read**: if an envelope exists read its own chunk (orders of magnitude smaller than the item
  chunk);
- **write**: if an envelope exists write it; if not, first borrow the host action to create one
  (`super::host_action`), and fall back to the byte-exact item chunk path only when that is also
  unavailable.

## Why creation borrows a host action

Neither ARA 2.0 nor REAPER's extension API has an entry to "create a take envelope":
`GetTakeEnvelopeByName` returns null when there is no envelope, and writing a chunk is exactly the
path rejected above. The host's own `Take: Toggle take pitch envelope` is the only entry that can
create it, so creation goes through `super::host_action`, which resolves the action by name and
affects only this one item/take.

## `NativeHost::create_take_pitch_envelope`

The action is a toggle. It is reached only when there is really no envelope, so an existing
envelope is never deleted.
