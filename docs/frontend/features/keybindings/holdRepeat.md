# holdRepeat.ts

Source: `frontend/src/features/keybindings/holdRepeat.ts`

holdRepeat.ts — hold-to-repeat execution manager

Provides a hold rhythm consistent with "paste" (clip.paste): pressing the shortcut executes once immediately → pause `initialDelayMs` → then repeat every `repeatIntervalMs`, until the key is released / the window loses focus / another key is pressed (= intent change, ends the hold).

Shared by actions like "add track", "clone selected tracks", "move parameter line up/down", and it also replaces the hold logic that was inlined for paste in TimelinePanel — all hold-repeat actions share one manager, one rhythm and one termination rule.

## Relation to OS auto-repeat

While a hold is in progress, OS auto-repeat events of the same key are swallowed by `consumeHoldRepeatKeyDown` (the rhythm is entirely controlled by the timer, avoiding double triggering); when no hold is in progress, OS auto-repeat is decided by each caller (e.g. arrow-key style navigation still uses system repeat in REPEATABLE_ACTIONS).

## Multi-listener safety

The global keydown is consumed only by the one capture listener of App (useKeybindings), which calls `consumeHoldRepeatKeyDown` (the timeline's independent shortcut listener has been merged into global routing). So the rule "non-repeat key = terminate" applies only to a **different key**: a genuine re-press of the same key is still rebuilt by the action path's `begin` (which internally stops first and then re-arms), equivalent to paste's restart semantics.
