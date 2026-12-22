# soulwindow.ts

Source: `frontend/src/theme/soulwindow.ts`

SoulWindow controller (theme + accent tokens).

## What this layer is

SoulWindow (FuouM/soulwindow) is a WinForms-style design system shared by several of the author's apps: `--sys-*` / `--sw-*` / `--tl-*` tokens and class names such as `.win-button`, `.ds-modal-*`. This app's `--qt-*` semantic tokens are bridged to these tokens in `index.css` (each keeps the old value as a fallback), so all existing styles (Tailwind `qt-*` utility classes and hand-written CSS) automatically take on SoulWindow's colors.

## Who owns the theme

During the migration it is still `AppThemeProvider`: it decides light/dark and the accent color, and hands the result to the controller here — the controller is only responsible for deriving tokens by SoulWindow's rules (the accent's hover / active / text contrast color, the focus ring…). The Radix accent color name in appearance settings is converted to hexadecimal through `RADIX_ACCENT_HEX` and handed to SoulWindow's color utilities.
