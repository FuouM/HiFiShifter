# soulwindow.ts

Source: `frontend/src/theme/soulwindow.ts`

SoulWindow controller (theme + accent tokens).

## What this layer is

SoulWindow (FuouM/soulwindow) is a WinForms-style design system shared by several of the author's apps: `--sys-*` / `--sw-*` / `--tl-*` tokens and class names such as `.win-button`, `.ds-modal-*`. This app's `--qt-*` semantic tokens are bridged to these tokens in `index.css` (each keeps the old value as a fallback), so all existing styles (Tailwind `qt-*` utility classes and hand-written CSS) automatically take on SoulWindow's colors.

## Who owns the theme

During the migration it is still `AppThemeProvider`: it decides light/dark and the accent color, and hands the result to the controller here — the controller is only responsible for deriving tokens by SoulWindow's rules (the accent's hover / active / text contrast color, the focus ring…). The Radix accent color name in appearance settings is converted to hexadecimal through `RADIX_ACCENT_HEX` and handed to SoulWindow's color utilities.

## Which of its styles are loaded

`index.css` imports SoulWindow's files one by one instead of `soulwindow/css`: `components.css`, `mobile.css` and `pro/daw.css` hold many parts this app does not use, and with all of them the CSS goes over the `check:bundle` budget. `frontend/scripts/prune-soulwindow-daw-css.mjs` writes `soulwindow-core.pruned.css` and `soulwindow-daw.pruned.css` with only the rules that can match. Rerun it after a SoulWindow upgrade, and after using a SoulWindow class for the first time.
