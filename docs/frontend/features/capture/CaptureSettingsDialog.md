# CaptureSettingsDialog.tsx

Source: `frontend/src/features/capture/CaptureSettingsDialog.tsx`

Capture settings.

## Why a dialog and not the old floating panel

The old panel (`CapturePanel`) squeezed two completely different things into one 460×320 floating window: **changing behavior** (monitoring, out-of-range handling, per-take limit) and **what just happened** (segment count, jump count, remaining buffer, peak, take list, host observation bits). The former are settings the user returns to adjust repeatedly; the latter are readings looked at only when troubleshooting. Mixed together neither side was comfortable, and it used a home-made layout that looked completely different from the project's other settings UIs (`RecordingSettingsDialog`, `TimelineDisplaySettingsDialog`).

Now: settings use `AppDialog` + `AppForm` (the same layout as site-wide settings), and diagnostic readings moved to the diagnostics bundle (the system_info of `plugin_diagnostics` already contains capture readings).

## Why "why it cannot be used now" lives here

The hover bubble of the transport-bar button can hold only one short phrase, while "the host did not hand the playback position to the plugin" needs a whole sentence, and the user must decide the next step from it (press play? check routing? change host precision?). This is where that sentence is read: all three entries (right-click on the button, the "View" menu, the error icon) point to the same window.
