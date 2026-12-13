# ChildPitchGroup.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ChildPitchGroup.tsx`

**Child-track pitch group**: appears only when a child track is selected; a pill with a dropdown plus an eye.

Child tracks split pitch into two conventions: `childPitchOffsetCentsParam` (cents offset) and `childPitchOffsetDegreesParam` (scale-degree offset). The dropdown switches between the two, and the pill itself shows the current convention (`pitchGroupLabel` / `pitchGroupTooltip` are computed by the toolbar and passed down); the eye toggles the secondary-parameter overlay curve of that convention.

## Why a separate file

It has the same interaction shape (pill + dropdown + eye) as the "formant group" in `ParamButtons`, but a completely different trigger condition (this one looks only at "is the selection a child track", not at the parameter descriptor). When they sit together, answering "why is there sometimes an extra pill" requires reading two non-adjacent conditional expressions.
