# fileBrowserViewOptions.ts

Source: `frontend/src/features/fileBrowser/fileBrowserViewOptions.ts`

View options of the file browser — the single source of types, defaults, normalization and label tables.

## Why a separate file

This option set has 10 fields and has to be read back from user config (`app_config.json`, `unknown` at runtime). Mixing "what the legal values are, where missing items fall to" with "how the UI renders" in the panel component scatters each field's default through JSX — once the backend returns an old-version config (missing fields) or a hand-edited one (wrong types), the panel silently deforms instead of falling back to defaults.

This file imitates the shape of `features/search/searchSettings.ts`: type → defaults → whitelist guards → `normalize*` → derived values → label tables.

## Historical relation to `audioOnly`

Previously "show media files only" and "last directory" were stored in localStorage inside `fileBrowserSlice`, and `sortMode` was not even persisted. Now the view options are unified here, and `normalize*` is responsible for migrating the old localStorage booleans in (see `migrateLegacy*`).
