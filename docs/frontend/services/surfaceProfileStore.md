# surfaceProfileStore.ts

Source: `frontend/src/services/surfaceProfileStore.ts`

In-process copy of the surface (form) profile: **synchronously readable, asynchronously initialized**.

## Why a "copy" and not asking the backend each time

The form decides too many things that must be fixed at **module-load time**: factory values of the dock layout, control density, the CSS token layer, the input profile. All these read points are synchronous (see the note in `mount.tsx`), and making them asynchronous would force all of them to reorder their timing — exactly the loss this repo already took once with `uiStorage`.

So the form and the preferences go the same way: `main.tsx` fills the data in **before dynamically importing the app**, and afterwards every module reads values already in place.

## Why the fallback is "desktop"

This is the zero-regression anchor: when the backend is unavailable (pure-browser preview, mock backend not installed, command failure), everything runs with desktop behavior — **byte-for-byte identical** to before this module was introduced. The reverse (falling back to mobile) would make developers inexplicably see the mobile shell in a browser.
