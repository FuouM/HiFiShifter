# clipSelectionModifiers.ts

Source: `frontend/src/features/keybindings/clipSelectionModifiers.ts`

clipSelectionModifiers.ts — resolution of the "click to select" modifier keys for timeline audio blocks.

The hard-coded Ctrl/Shift selection modifiers that used to be scattered across TrackLane / ClipItem / ClipEdgeHandles / useClipDrag are unified into configurable bindings:

- modifier.clipMultiSelectToggle (default Ctrl / macOS ⌘): hold and click to toggle multi-selection;
- modifier.clipRangeSelect (default Shift): hold and click to range-select from the anchor.

## Semantics (aligned one by one with the hard-coded era)

- The two selection modifiers are mutually exclusive: when both are pressed (or configured to the same combination) both fall back to plain single selection, to avoid ambiguity. Detection is based on a subset match of `isModifierActive` (the required modifiers being down is enough; extra modifiers are allowed), so the exclusion must be made explicit.
- When the physical Alt (`getModifierState`, not the configurable stretch-binding state) is down, both are bypassed: Alt carries Slip/stretch drag semantics on the timeline, and the click then follows the plain-selection preparation rather than being treated as a selection modifier. The physical-key check is decoupled from `altPressed` (the configurable stretch modifier), so that when the user binds stretch to Ctrl/Shift the selection behavior is not hurt by mistake.
