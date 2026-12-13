# mobileWindows.ts

Source: `frontend/src/shell/mobileWindows.ts`

The "Window" section of the mobile drawer: the only entry to **open / close every panel**.

## Why this block is needed

Desktop has the "View → Window" menu, and mobile previously had no counterpart at all: once the close button (the cross) on a tab strip was tapped by mistake, that panel disappeared from the screen and **nowhere could it be opened again** — users could only restart the app, and even a restart might not recover it (the layout is persisted, and a closed panel is still closed at the next startup). This is the real destructive power of "mis-tap close": not closing the wrong thing once, but having no way back afterwards.

So the window section carries three things:

1. **List all panels** (not only open ones), one switch per row — closed ones can be reopened;
2. Provide an **explicit** "Close current window" entry, replacing the small cross on the tab;
3. Put "Reset layout" in the same place — after the layout is dragged into a mess, the user needs a button that surely returns to the origin.

## Why pure functions

The drawer's section model must be assertable directly by unit tests ("a closed panel is still in the list, with `visible === false`"), rather than by mounting the whole drawer and counting DOM nodes.
