# paramBlockStructureToken.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockStructureToken.ts`

The **structural fingerprint** of an edit set.

## What question it answers

"Has the shape of these blocks been changed by a third party." A visual preview should be removed only when the **structure** changes — one drag changes only `value` (the block center) and the curve, not the shape.

## Why `revision` cannot be used

`ParamBlockEditSet.revision` is a **content generation** on the frontend (+1 for each block placed, +3 for one split) and a **CAS generation** on the backend (+1 per commit, unrelated to the value the frontend passes). The two are **not comparable**, so the old implementation's "ownership of one's own committed revision" (`ownedEditRevision`) never matched the server's response — at the moment the response landed, the preview was judged a "third-party structural edit" and removed, the curve returned to the old value, and when the authority arrived it jumped to the new value. What the user saw was "after release, first bounces back to the old parameter, then takes the new one".

## Included

Block id, deletion marker, geometry (for take members: clip / take / cycle / source interval / label; for root: seconds interval; for group: children recursively), transition width, baseCover coverage.

## Not included

`value` (the block center), `revision`, `createdSeq`, and the block's order in the array.

## Why `value` is excluded

Dragging the block center is a **value** edit, not a structural edit. Counting it as structure would make one drag remove its own preview — exactly the cause of "bounces back first".

## Why a string

It is the identity of the visual epoch, which must be comparable, printable and able to appear in diagnostics; hashing into 32-bit hex is only for brevity.

## Symptoms of violating the boundary

- Counting `value` ⇒ after dragging a block and releasing, it removes its own preview (bounce-back);
- Counting `revision` ⇒ same as above, and more hidden (the server revision is unpredictable);
- Missing one kind of geometry ⇒ after a third-party split / stretch / Clip swap the preview is not removed, leaving a ghost block on screen.
