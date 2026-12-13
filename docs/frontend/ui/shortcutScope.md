# shortcutScope.ts

Source: `frontend/src/ui/shortcutScope.ts`

The modal scope for global shortcut suppression.

## Why a unified mechanism is needed

Previously there were three independent `document.body` attributes: `data-keybindings-dialog-open`, `data-quick-search-open`, `data-silence-dialog-open`, written in 3 components and read in `useKeybindings`. Two consequences:

1. **The great majority of dialogs had no suppression at all.** Of 42 dialogs only 3 were wired into this mechanism, and the other 39 triggered playback on space and timeline actions on letters — keys leaking through to what is behind. This was not negligence but too high a wiring cost: to make a new dialog suppress shortcuts, one first had to know such a "magic attribute" exists, then write setAttribute / removeAttribute / cleanup oneself.

2. **Overlap could not be expressed.** When two dialogs are open at once (for example a conflict confirmation popping up inside an export dialog), each managed its own attribute, so the one closed first would lift the suppression while the other was still open.

It is now "reference counting + a single attribute": any modal surface acquires once and releases once, and suppression is lifted only when the count returns to zero. `AppDialog` joins automatically, so a new dialog is **correct by default**, and the author does not need to know any details.
