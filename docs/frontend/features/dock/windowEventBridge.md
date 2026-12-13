# windowEventBridge.ts

Source: `frontend/src/features/dock/windowEventBridge.ts`

Cross-window UI command bridge.

DOM CustomEvents propagate only inside one window: when the file browser in a detached window emits "open project / import MIDI / import folder", the main window's App does not receive it; edit operations emitted by the main window MenuBar cannot reach the parameter editor in a satellite window either.

This module makes the "window target" explicit:

- `main`: consumed only by the main window (file open, import, dialog host);
- `activeEditor`: consumed by the most recently focused editing window (parameter-edit commands);
- `all`: only for explicit broadcast notifications.

Delivery is a Tauri global emit + an immediate local dispatch in this window; after receiving a remote envelope it only does a local DOM dispatch and never emits again (origin + targetWindow double filtering prevents echo).
