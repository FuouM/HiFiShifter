# timeContextMenu.ts

Source: `frontend/src/components/layout/timeline/timeContextMenu.ts`

The time display menu items: **primary/secondary unit + readout position + copy cursor time + display settings**.

## Why a single copy

The ruler context menu and the context menu of the playback cursor time readout must offer exactly the same group of settings. Writing each separately ends in "both places can change the unit, but only one persists the result", or the checked states of the two do not match, so the two entries the user sees do not describe the same thing. There is only one builder function here: the pure function `buildTimeContextMenuItems` is responsible for the shape, and the hook `useTimeContextMenuItems` is responsible for wiring (read Redux, write back and persist).

## Why the ruler's "speed mapping" group is not here

Those items hold **by coordinate on the ruler** (where you click, which change point is hit), while the readout has no coordinate to use. Putting them into the shared builder would only force every call site to fake a `clickedSec`. What is shared is the "time display" group, not the whole menu.
