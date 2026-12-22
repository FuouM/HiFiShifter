# usePianoRollEditSession.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollEditSession.ts`

The parameter editor's **edit-session state**: what is selected right now, what is being drawn, what is in hand.

## Why a separate hook

This segment used to sit between the vertical scrollbar conversion and the data-fetching hooks (near the front of the model). It is a group of **unrelated names with the same semantics**: the mutable state of an edit session — multi-selection, morph preview overlay, canvas cursor, in-progress stroke and pan gestures, the param-line clipboard slot, and the "stroke in progress" flag. They all matter only **within one edit session**, and all disappear together when the panel unmounts.

## Ownership unchanged

State still belongs to the panel (remounting the panel resets it to zero, as before the split); only the declarations are moved into the sub-hook, which hands them back to the panel. The hook's call site is the position of the original first statement, so the registration order of the two internal effects is **identical statement for statement** to before the split.

## Why `liveEditActiveRef` is a controlled flag with an edge callback

More than a dozen gesture teardown branches write it, and any write of `= false` must re-trigger one deferred refresh — made a controlled flag, there is no need to remember to call it at each of the dozen-plus places (miss one and the curve stays on old data).
