# uiStorage.ts

Source: `frontend/src/services/uiStorage.ts`

Persistence outlet for user-interface preferences.

## Why it is needed

These values used to exist only in the WebView's `localStorage`. The standalone app's WebView2 user data directory is stable, so it always "worked" there; but the plugin window's user data directory is a **per-process** temporary directory that is lost when REAPER exits — the user's language, shortcuts, appearance and timeline zoom returned to factory defaults every time. After writing the same keys into the backend's config file as well, the two forms can also share one set of preferences: an appearance tuned in the App looks tuned in the plugin.

## Why reads still go through `localStorage`

Many read points are synchronous, and some happen at **module-load time** (`keybindingsSlice` reads overrides when building the store, `themeStorage` reads the appearance). Making reads asynchronous would force these call sites to reorder their timing. So at startup `hydrateUiStorage()` first **pours the backend snapshot back into** `localStorage`, after which all synchronous reads work as before; writes land on both `localStorage` (synchronous cache) and the backend (durable + shared).

## Why only whitelisted keys are synchronized

`localStorage` also holds a pile of local diagnostic/performance keys; they belong to this debugging session and should not travel with the user's configuration; log diagnostics are now driven by the level under "Help → Log verbosity" and no longer depend on any localStorage switch.

## Why this module does not import `hostCapabilities`

It indirectly depends on the i18n provider (the React component chain), while this module is referenced by **leaf modules** such as `keybindingStorage` — their node unit tests do not install jsdom, and one more import layer would blow up at the moment of `import`. The criterion goes through the **zero-dependency** `hostDetect` (the same source as `isPluginMode()`), and the criterion is no longer copied locally.
