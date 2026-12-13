# ToolbarOverflowMenu.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ToolbarOverflowMenu.tsx`

The "⋯" of the parameter toolbar: when width is insufficient, it **moves** the right cluster's controls into a menu instead of hiding them.

## Why not hide

Tiers 1-9 of the yielding ladder cut redundancy (repeated title text, shrinkable sliders). After tier 10, every remaining item is a **sole entry** — the algorithm dropdown, static parameters, parameter pills. Hiding them means "when the panel gets narrow, some feature disappears", which is far worse than ugly layout. Moving them into a menu takes the width to zero and loses no feature.

## Why the menu content directly reuses those three components

Their interactions (the pill's dropdown, the eye, the gate greying, the separation switch) are all written inside the components. Copying them for "a different layout when narrow" would mean two sets of parameter buttons to keep in sync from then on — exactly the loss this repo has repeatedly suffered. Only the **layout direction** changes here.

## Why the menu content exists only while open

The menu unmounts when closed. The inline copy is kept in the DOM by `ToolbarSlot` with `display: none` (measurement needs it to remain), while the copy in the menu mounts only when the user actually opens it — so at most one copy is live at any moment.

## The copy in the menu must render "in full"

These components read `toolbarTier` from the model to decide whether to yield. Passing the **inline** tier through unchanged would make them yield again inside the menu: at tier 11 the tension / breath pills, the reference-track group's text and Import MIDI would all vanish in the menu — while the whole point of "moving into the menu" is losing no feature. Here `NEVER_HIDE_TIER` (a negative number = does not take part in yielding) is passed uniformly instead.

## Why the trigger is always mounted

See `ToolbarSlot.showAt`: if rendered conditionally by tier, the button would still be in the DOM when measuring tiers 0-9 and be counted into the width, so the same width would give two answers (after narrowing to tier 10, it must be widened another 28px to recover).

## "A menu inside a menu"

The panel hosts `ReferenceTrackGroup` and `ChildPitchGroup`, each carrying its own dropdown. Clicking an item of the inner dropdown **must not** close the outer one — this is guaranteed by the layer stack of `ui/menuDismissStack` (anchored menus register themselves when opened).
