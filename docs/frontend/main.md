# main.tsx

Source: `frontend/src/main.tsx`

Entry: get user preferences in place first, then load and mount the app.

## Why "hydrate first, then import"

Preferences (language / shortcuts / appearance / timeline zoom…) are held by the backend's shared config file, and many of their read points are synchronous, some even happening at **module-load time** (`keybindingsSlice` reads overrides when building the store, `themeStorage` reads the appearance, `fileBrowserSlice` reads the last directory). If the app were statically imported first and hydrated afterwards, those reads would already have been fixed to empty values — the UI would start with the default appearance and default shortcuts, and users would see "settings were not saved".

So this file **does only two things**: fill in the data, and dynamically load `./mount`. All application modules are evaluated only after `hydrateUiStorage()`. The top-level `await` is supported by the build target (`import.meta.env` and `await import` are already used in existing code).
