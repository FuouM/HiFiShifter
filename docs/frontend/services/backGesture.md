# backGesture.ts

Source: `frontend/src/services/backGesture.ts`

The Android back key / back gesture.

## Why it is needed

Tauri's `TauriActivity` turns `handleBackNavigation` off (it only makes sense in multi-page WebViews), so the back key goes to the system default — `finish()`, **the whole app exits**, even when the user has a dialog, drawer or quick search open. The mobile convention is "the back key first closes the topmost layer", and only the DOM knows "what the topmost layer is".

So the decision is made in the web page: when the native side gets the back key it runs `window.__HFS_HANDLE_BACK__()`, and only if it returns `"exit"` does it really exit (see `MainActivity.kt`). The native side no longer maintains a second stack of "what is open" — it would inevitably diverge from the real UI.

## Three-level decision, order is priority

1. **Radix overlays** (dialogs / menus / dropdowns / quick search): send them one Escape. This is their native close gesture and goes through their own `onOpenChange` and unsaved-changes guards — far more reliable than us finding "where the close button is".
2. **Registered handlers** (self-drawn overlays such as drawers): see `registerBackHandler`.
3. Neither → exit.

## Why there is no "press again to exit"

The app already has auto-backup and explicit saving, and the Android back key on the root screen means "leave the app". An extra press would turn this most common gesture into two, yet buy no data safety — the real guard is on the save path, not on the back key.
