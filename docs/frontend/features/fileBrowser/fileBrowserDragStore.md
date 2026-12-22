# fileBrowserDragStore.ts

Source: `frontend/src/features/fileBrowser/fileBrowserDragStore.ts`

The "hover side-effect suppression" flag during a file-browser drag.

## The problem to fix

When a row in the file browser is pressed to start dragging, the tooltip enters "pinned" mode (`AppTooltipProvider.onPointerDown` pins when it sees a `data-tooltip` element), and while pinned the bubble follows the pointer — so when the row is dragged into the timeline, the file browser's ToolTip floats along with the mouse all the way.

## Why an external store and not Redux

Same as `dockDragStore`: during a drag every `pointermove` would wake components that subscribe to the whole store (the menu bar, the 33 Hz playback poll). This flag is read synchronously only inside pointer events, takes part in no rendering and has no subscribers — so only a module-level boolean is needed, not even the subscription mechanism of `useSyncExternalStore`.

## Why only one field, "is it active"

The flag answers just one question: **should the tooltip disappear**. The dragged content and coordinates are carried by the `hifi-file-drag` event; no second copy is made here.

## Why it is set true only after the threshold is crossed

Before the threshold the user is only clicking (selecting / auditioning), and the bubble should show as usual — suppressing early would make the bubble vanish inexplicably when "clicking a file name".
