# PenInputDialog.tsx

Source: `frontend/src/components/layout/PenInputDialog.tsx`

Pointer-device (touchpad / drawing tablet / stylus / touch) input settings dialog.

Background: the gesture layer was originally designed only for "mouse + keyboard modifiers" — fine adjustment required Ctrl pressed with the other hand, secondary gestures only worked through right click, and continuous adjustment existed only on the wheel. On touchpads (no side/middle buttons), pen tablets (the other hand holds the tablet) and touchscreens (no modifier keys at all) this is respectively awkward, impractical and nonexistent.

This dialog **exposes those device-specific compensations in one place and makes them switchable**: once any one is turned off, behavior returns to "same as a mouse". Device **capabilities** (whether there is a pressure channel) are not configured here but determined at runtime from events by `utils/inputProfile.ts`.

Interaction conventions (same as other settings dialogs):

- Settings are edited as a draft and persisted only when "Save" is clicked;
- The draft is initialized only once, at the moment of "open", so that the effect re-running after saving does not clear the hint;
- Dropdowns and number inputs consistently use the `AppSelect` / `AppNumberField` primitives; wheel stepping and the "fine adjust" modifier are built into the primitives.
