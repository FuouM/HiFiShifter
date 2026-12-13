# AppChrome.tsx

Source: `frontend/src/shell/AppChrome.tsx`

The **only** assembly point of the application shell.

## Three problems it solves

1. **Form branching exists in one place only.** Previously nowhere answered "what does this UI look like on mobile" — every component judged on its own. Now only this file reads `appForm()`.
2. **Root container metrics exist in one place only.** `100dvh` (not `100vh`), safe-area insets, `overflow: hidden`, `relative` (the drawer's positioning reference) — these must all hold at the same time, and writing them separately misses one (typical symptom: the bottom toolbar is covered 8px by the gesture bar).
3. **The drawer's lifecycle is at the same level as the shell.** The drawer must cover the top bar and bottom bar, so its state cannot live in the bottom bar (when the bottom bar is covered by the drawer the state is still there, but the positioning reference is wrong).

## Why `App.tsx` only has its render tail replaced

It has 4800 lines, holds about 40 dialog states and 20+ effects. Extracting state is a high-risk, no-gain refactor; extracting the shell is low-risk, high-gain — see design document §5.5.
