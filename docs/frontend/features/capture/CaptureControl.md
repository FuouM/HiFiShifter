# CaptureControl.tsx

Source: `frontend/src/features/capture/CaptureControl.tsx`

The capture control on the transport bar (the main entry in plugin form).

## Why the entry is on the transport bar and not a panel

The user's mental model of "record" is a key on the transport bar; Melodyne's Capture lives there too.

## This only answers "what happens if I press this key now"

The main toolbar is a container that **wraps by function group** (see `AppToolbarGroup` in `ui/Toolbar`), and in plugin form its width is decided by the host's window — measured, it can be very narrow. So:

- **Never wrap inside a group.** Previously an extra readout row appeared while recording; that row made the whole toolbar taller, while the bar then had only a fixed height with vertical clipping, so the readout was cut off and showed up as "clicking record messes up the layout". All readouts now go into the icon and the status chip, and the group stays a single row (`whitespace-nowrap` of `AppToolbarGroup`).
- **The key uses an icon, not text.** The icon's `tooltip` is also its `aria-label`, so no text does not mean no name.
- **The tooltip is a single short phrase.** "Why it cannot be used now", "what the peak is", "whether the host is playing" belong to the **settings window** (reached by right-click or the menu), not to the hover bubble. Hover means "I am about to press this key, what will it do", not a manual.

## Why readings use project seconds and not "frames"

The timeline unit the user sees is seconds; the backend gives project frames (the only unambiguous quantity). Conversion happens only in two places: `framesToSeconds` / `frameToSec`.
