# usePianoRollEditCommands.ts

Source: `frontend/src/components/layout/pianoRoll/panel/usePianoRollEditCommands.ts`

The parameter editor's **edit commands**: select all, command dispatch, and the wiring of clipboard keyboard handling and external sync.

## Why a separate hook

This segment used to sit between the interaction callbacks and the selection actions (in the middle part of the panel model), but it is a complete chain: where commands come from (context menu / MenuBar events / keyboard / host forwarding), how they are resolved into one parameter write (the routing table of `runEditOp`), and how the clipboard slot stays consistent between "copied in this panel" and "copied in another panel / the scratchpad".

## Why `handleEditOp` is handed over through a ref

The interaction layer (`usePianoRollInteractions`) is constructed **before** this hook, and what it receives is a stable `stableEditAction`, whose real implementation is refreshed during render through `handleEditActionRef` — so the command implementation can update with renders while the interaction layer's callback reference stays constant (otherwise every render would rebuild the whole gesture chain).

## Ownership unchanged

Selection, clipboard and parameter views still belong to the panel and data-fetching hooks; here only the statements are moved into a sub-hook: call sites, hook order and dependency arrays are all kept in place.
