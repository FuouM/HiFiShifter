# binding_retry.rs

Source: `backend/hifishifter-plugin/src/render/extension/binding_retry.rs`

Region-to-host-item binding: verify first, solve second, bounded backoff on failure (WP-9 / RC-9).

## Old and new behavior

Old: every geometry refresh re-ran "enumerate the whole track tree + match geometry uniquely" for every assigned
region. That is an O(region x item) host call chain, and in the vast majority of rounds its conclusion does not
change: the user did nothing and the UI is only polling at 10 Hz.

New: once a binding holds, each later round only verifies it: the item is still in the document inventory and its
playback range still contains the region's playback range. Verification reads only local facts (inventory + region
table) and makes no host call at all. Only a failed verification triggers one re-solve.

## Why verification can be trusted

The inventory is a fact given by the host and refreshed by the document-level settle; the region table is given by the
ARA model. Both are more reliable than "this round's enumeration happened to miss one item". The criterion uses exactly
the same epsilon as the containment criterion of `unique_geometry_for_region` (`CONTAINMENT_EPS_SEC`): if binding and
verification gave different answers to "is it inside", "can be drawn but cannot be dragged" would come back in another
shape (a successful binding judged invalid by the next verification, shown as "the clip keeps waiting for the host"
although it sits fine in the host).

## Why backoff

"The user really deleted that item" and "the inventory has not enumerated it yet this round" have the same shape under
verification. A failure in the first round may be only lag; a failure in the second round almost certainly means the
structure really changed, and from then on it backs off by 2 s / 4 s / 8 s, at most 5 attempts. Backoff stops moments such
as "delete 52 items" from turning the host thread into a chain of re-solves, and lets the readings state "awaiting the host"
explicitly.

## `BindingRetry`

Per instance, not per document: backoff answers "does this instance need to issue another host enumeration this round".
REAPER creates one instance per region, and sharing one document-level counter among 53 instances would tie them together
with one rope: the failure of any one instance would stall all of them.

`keys` remembers the region keys of the last failure. Backoff is about "this set of regions keeps failing to bind"; after the
host reassigns, the same instance may hold a completely different set of regions, and charging the old failure count to the new
set would treat something already past as the current verdict (a new region would start out "awaiting the host").

`MAX_ATTEMPTS`: re-solving must stop. "This region cannot be bound in this project at all" is a structural verdict (FX on a
folder parent track versus all items in the folder, regions of a looped extension, ...). Without stopping it would be a
whole-project enumeration every 8 s that never converges, and each enumeration runs on the host thread.
