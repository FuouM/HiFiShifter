# SearchTranslitToggle.tsx

Source: `frontend/src/components/layout/search/SearchTranslitToggle.tsx`

"Pinyin matching" toggle (left click on/off, right click opens the full menu).

## Why left click is the toggle

The three buttons on the search row must be operable in the same way — regex and "show media files only" are both "click = on/off". This used to be a three-way menu, mixing two interactions in the same row: users first had to guess "will clicking this button toggle, or pop something up". Now the left-click semantics of all three buttons are identical.

## Why the right click holds the original menu

The only decision that really changes while searching is "on / off", so it deserves the left click; but strictness (smart / fuzzy) and the per-language sub-switches are **not touched again after being tuned**, and putting them on left click would force every click to first pop a menu and then choose an item. Right click is "the full settings of the same control", which neither takes space nor interrupts the single semantics of left click.

The right-click menu has the same content as the original three-way menu, plus "Manage in settings…" — that setting applies simultaneously to the file browser, quick search, the shortcuts panel and the font list, and needs a permanent entry.

## Why the icon is "文A" and not "Aa"

In editors like VS Code / JetBrains, `Aa` means **case sensitive**, and next to a search box it would be misread outright. "文A" is the mark used by Wikipedia's language switcher, meaning "between different scripts", which corresponds exactly to this feature (typing Latin letters to find CJK text); and like the `.*` of the regex button on the same row, it is a character mark that is "recognizable at a glance" rather than a graphic.

## Why the tooltip states the level

The toggle can only express "on / off", not "smart or fuzzy". Without writing it out, the user would have to open the menu to learn which level is current.
