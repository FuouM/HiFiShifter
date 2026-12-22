# ChoiceList.tsx

Source: `frontend/src/ui/ChoiceList.tsx`

An option list that executes on click.

## The problem it solves

Three places hand-wrote the same shape: the mode choice of file import, the track choice of multi-track media, and the theme choice of appearance settings. All three are "a column of clickable cards, executing directly on click", and each wrote out the same class (`w-full text-left px-3 py-2 rounded-lg border hover:bg-qt-hover`), and each missed the same keyboard contract — the first two did not even have Esc, let alone arrow keys.

## Division of labour with `AppSelect`

This is the precondition of this primitive's existence, not duplicated work:

- `AppSelect`: **select first, confirm after**. The value lands on the control first and is committed by a button in the dialog footer. Suited to form fields ("export format").
- `AppChoiceList`: **click to execute**. No value is stored; selecting triggers the callback immediately. Suited to one-off forks such as "how do you want to do it" ("lay out by time / lay out by track / as Take").

Putting "click to execute" into `AppSelect` would make users think they must press OK again; conversely, making a form field an `AppChoiceList` would make users think selecting takes effect at once. The two cannot replace each other.

## Keyboard

Reuses `useMenuKeyboard`: arrow keys cycle, Home/End go to the ends, Enter/Space are handled natively by real `<button>`s, and keys are not stolen when focus is in an input. `role="menu"` + `role="menuitem"` is honest semantics — each item is an **action**, and nothing is left in a "selected state" after selecting (the `aria-selected` of `listbox` would lie here). This role also makes the global shortcut dispatcher automatically give way on arrow keys (see the composite-control yielding rule of `useKeybindings`).
