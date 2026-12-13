# SmoothingSlider.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/SmoothingSlider.tsx`

Edge smoothness: label + slider + percentage readout.

The three form a group of controls that **yield in order by toolbar tier** (see each `ToolbarSlot`'s `hideAt`): full name (5) → percentage readout (6) → slider (7). The order is by "information value": the name can go, the readout cannot, and the control stays last.

## Why a separate file

This group of controls holds the toolbar's densest piece of layout knowledge:

- The slider's `flex-basis` must be 0 (not `auto`); otherwise the shrink amount is distributed proportionally to the basis, and in a narrow container it only shrinks to 102px and still takes the lion's share; with a basis of 0 it takes only "what others leave over";
- The lower bound 16px is the **smallest width actually reachable** (0 × shrink is always 0); any narrower and only the slider remains with no visible track;
- The percentage readout is marked `data-toolbar-volatile`: it changes every frame while dragging the slider, and the layout signature records only its length, otherwise every frame would trigger a measurement.

When these constraints are mixed into the toolbar's inline layout, any change may bring back the old defect "the slider cannot shrink" (see the comment on the slider).
