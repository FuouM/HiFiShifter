# ParamButtons.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ParamButtons.tsx`

The run of pills in the parameter toolbar **driven by backend descriptors** (including two composite groups).

Three branches:

- `formant_shift_cents`: formant shift has two parameters, "track level / child-track level", merged into one pill with a dropdown (`ParamGroupButton`);
- `volume`: volume and dynamics share the same dimension and mixing level, merged into one pill + dropdown, with the eye applying to the whole group;
- other parameters: a plain `ParamToolbarPill`, plus the "effect-parameter gate" (greyed out and uneditable when Compose is off / the breath separation switch is off) and the "switch at the head of the breath group" (the only entry of the separation switch).

## Why a separate file

This map contains three different rendering rules, and the **render order** is the toolbar's left-to-right order (`orderedProcessorParams` has already sorted pitch → algorithm params → volume/pan). When it is sandwiched between the reference-track group, the child-track pitch group and the algorithm dropdown, the toolbar's readability breaks; after the split, "how parameter buttons come about" lives in this one place.

## Two-level yielding of the gate

When the toolbar width is insufficient at tiers 3/4, gated pills move one by one into the slot by `gatedPillHideOrder` (the 0th at tier 3, the 1st at tier 4); the pill at the head of the group **also yields**, but the separation switch to its left stays — it is the only entry to turn breath/tension back on.

Yielding always goes through `ToolbarSlot` (changing only `display`) and **never `return null`**: tiers are measured from content width, and if content changes with the tier it becomes self-feedback — hide one → narrower → no need to hide → show again, one round per frame, which the user sees as controls flickering back and forth (see the iron rule in the `toolbarOverflow` module header).
