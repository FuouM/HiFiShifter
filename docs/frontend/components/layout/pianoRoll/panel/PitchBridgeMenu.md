# PitchBridgeMenu.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/PitchBridgeMenu.tsx`

The "REAPER Take pitch" split button and scope menu on the parameter editor toolbar.

## Why it lives in the parameter editor

In the plugin, where users actually stay is the parameter editor, not the timeline — most timeline functions are carried by the host itself, and only this plugin has this pitch line. The previous entry was only the context menu of timeline clips, which meant "to push this track's pitch to REAPER" you first had to go back into the host and select a clip, while the user is right now tuning it in the parameter editor.

## Why there are three scopes rather than "the current clip"

The parameter editor has no notion of "current clip" — what it has is the **track being edited**, the **drawn selection**, and the whole project. All three scopes fall directly out of these three existing facts, so the user need not first build a new kind of selection state.

## Why every item carries a count

Two of these three entries rewrite many clips at once ("all clips" easily exceeds a thousand in a real project). Writing "how many this will touch" in the menu is the only guard available **before the click**; a report afterwards can only tell how many were changed wrongly.

## Why flat items with group headings rather than a submenu

Repository convention (see AppMenuItemSpec.items): items that one wants to click straight away on right click / open should not be stuffed into a submenu; an extra hover is an extra cost. These 6 items are homogeneous and enumerable, and flat + two heading rows reads fastest.

## Why the **whole item is not rendered** when the host does not support it

canBridgeHostTakePitch() is a capability bit (the host is REAPER and the backend found the envelope API). In the standalone app these two directions are meaningless; rendering a permanently greyed-out button would make "this feature is broken" the first impression — the same policy as the clip context menu.

## Interaction must be isomorphic to adjacent buttons

Every icon button in this row follows one protocol: **left click = do the thing now, right click = expand a menu below that button**, and the small triangle at the bottom right is drawn by AppIconButton's menuCaret ("there is more on right click"). Previously this entry was "left click opens the menu" yet carried the same small triangle — a reader clicking by the neighbors' rules got something else: the menu. The same mark within the same row cannot have two meanings, so it was changed here to left click executes, right click picks.

## Why left click gives "export" rather than "import"

Export only copies the line in the plugin to the host: **the source does not move**, running it again gives the same result, and the cost of a mis-click is one host undo. Import is the opposite — it overwrites the line the user is editing with the take pitch, and that is the only finished product in this plugin; one mis-click and the finished product has different content. The repeatable side is left to the left click, and the irreversible side to the menu (the user clicks only after seeing the scope and counts in the menu).

## Why left click is fixed to "current track" and does not remember the last scope

Remembering the last one would turn "a click" into "a click that may rewrite the whole project" — the meaning of the same button would vary with the previous choice, and muscle memory becomes unreliable. Batch scopes enter only from the menu, where every item shows its count.

## The last menu item is a switch, not a seventh scope

After "auto-write Take pitch" is turned on, every pitch edit the user makes in the parameter editor makes the plugin write the envelope into the host by itself about 0.4 s after they stop — so this menu changes from "convert once now" to "never ask me again". It is a separate row placed after a divider: the six items above all rewrite things **immediately**, while this one only changes a switch; mixing it into the same group would make one right click show seven things that look alike, one of which shows no visible change when clicked.
