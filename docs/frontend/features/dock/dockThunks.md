# dockThunks.ts

Source: `frontend/src/features/dock/dockThunks.ts`

Reading and writing of dock settings.

## Why writes are debounced

Dragging a splitter or moving a floating window triggers a layout change at the instant of release; but the "release" itself may happen repeatedly in a row (a few drags, several width adjustments). The backend `save_ui_settings` is "read-modify-write the whole config file + atomic replace + backup copy", about 8 file operations, a clearly expensive call (see the comment of `config/store.rs::save_config`). So layout changes are merged into one debounce window for writing.

## Why hydrate must come before writes are allowed

The slice's initial state is the factory layout. If a write were triggered for any reason before the on-disk content is read, the user's layout would be overwritten by defaults — the most annoying failure of the kind "I opened the app and my UI was reset". The `hydrated` flag is that gate.
