# playheadTimeSlots.ts

Source: `frontend/src/components/layout/transport/playheadTimeSlots.ts`

The **mount facts** of the playhead-time slots.

## Why a registry is needed

`auto` is a priority chain (see `AUTO_PLACEMENT_PRIORITY`): each level in the chain is conditioned on "that slot is really mounted right now" for the chain to fall through. If each slot only judged "should I render" inside its own JSX, no single place would know whether **the others** still exist — the resolver function could only degrade into hardcoding one slot, which is exactly why "auto" did not live up to its name.

## Why a module-level store and not a context

The slots are spread over three unrelated subtrees (ActionBar / the App status bar / TrackList); a context would require adding a provider layer to the whole App, while this state is really about "are these three components present" and has nothing to do with the React tree structure. An external store + `useSyncExternalStore` lets each slot register itself, and none of the three hosts needs changing.

## Why the first frame is `null`

Registration happens in an effect, so there are no facts in the first frame. `null` means "not yet measured", and resolution treats it as the head of the chain — the readout appears in the right place on the very first frame, instead of flashing absent and appearing next frame (which would cause a visible horizontal jump in the toolbar). Likewise, when all slots are unmounted it goes back to `null`: StrictMode's double mount and unmounts between test cases leave no "all false" residue.
