# hostKeyRelay.ts

Source: `frontend/src/services/hostKeyRelay.ts`

Decision on yielding host-specific shortcuts (Host Key Relay).

## Problem to solve

In hosts that do not support ARA, the plugin cannot obtain `ARAPlaybackControllerInterface`, so `playback.toggle` / `playback.stop` are necessarily rejected by the capability matrix, popping only "the current host does not provide this interface". But when the user presses Space, the intent is to **let the host play** — and Windows keyboard messages do not bubble up to the parent window, so the host never receives the key. The result is a dead corner: the plugin cannot do it, the host did not receive the key.

## This module only answers "should this key press be yielded"

"How to yield" (re-posting the window message / synthesizing an event) and "whether yielding succeeded" are both on the native side (see `backend/hifishifter-plugin/src/editor/host_key_relay/`). The two sides each answer half, and the criteria are not duplicated.

## Iron rule: only forward the key that was pressed, never translate intent

The plugin does not guess the host's keymap — it merely "doesn't swallow". If the user presses Space, the host receives Space. So this module also does **not** map to "send the host some action ID".

## One rule, two entries

- Entry A (`denied`): the plugin **recognizes** this key (a binding matched), but the capability matrix says it is not the plugin's job;
- Entry B (`unbound`): no binding matched at all — the plugin never handles it.

Together they are that one rule: **the plugin owns only its own keymap, the rest belongs to the host.**
