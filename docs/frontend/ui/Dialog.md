# Dialog.tsx

Source: `frontend/src/ui/Dialog.tsx`

Dialog composition shell — the **only** structural source of the app's 42 dialogs.

## Status quo and problems

At audit time the repo had 42 `<Dialog.Root>` / `<Dialog.Content>`, all hand-written, with no shared shell. Hand-writing itself is not the problem; **scattered specs are**:

- Widths used 14 different literals (340/360/380/400/420/440/460/480/520/560/620/720/760/860), and half went through `maxWidth="620px"` and half through `style={{ maxWidth: 460 }}`;
- **Enter never confirms**: the repo has 0 `<form>` and 0 `type="submit"`, so about 38 of the 42 dialogs do nothing on Enter — the most basic default-button convention of the desktop is missing, and only 5 places wired Enter by hand;
- **Esc and outside click have no unsaved-changes guard at all**: of the 42, only 1 guarded outside click and 1 blocked Esc, and the other 40 close in an instant;
- **5 ways of capping height**: Radix ScrollArea, inline maxHeight+flex, Tailwind `max-h-[240px]`, `max-h-[50vh]`, and about 30 with no cap at all (including a 400-line recording settings dialog and 8 edit dialogs) — on small windows the content overflows the screen;
- **Closing is not uniform**: 32 places use `<Dialog.Close>`, and about 22 others use `onClick={() => onOpenChange(false)}`;
- `onKeyDown` bubbling is blocked in 32/42 and missed in 10 (6 of the missed ones are in `App.tsx`, which causes pressing space inside a dialog to trigger playback).

This shell does each of these 9 things once, and **a new dialog is correct by default** — the author does not need to know that Enter must be wired to a form, Esc needs a guard, or shortcuts need suppressing.

## Significance for the extension API

When a third-party panel opens a dialog, it directly gets the same interaction protocol as the built-ins (Enter/Esc/focus/shortcut suppression), without reinventing it.
