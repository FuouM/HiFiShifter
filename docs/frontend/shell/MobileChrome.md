# MobileChrome.tsx

Source: `frontend/src/shell/MobileChrome.tsx`

Mobile-form shell: top bar + drawer + bottom bar + modifier-key row + menu sheet.

## Why "a different shell" and not adding mobile styles to MenuBar

The desktop top bar is two layers of menus (MenuBar + ActionBar), whose precondition is "a mouse can precisely hit 24px menu items". On mobile: the two layers together are 64px tall, taking 7.6% of an 844px screen; menu items need secondary hover to expand, and touch has no hover. Squashing it into one row of icons does not get better — of 135 actions fewer than 10 fit in one row. So the mobile shell form is a **drawer**: one hamburger button gives access to all actions, at the cost of one tap.

## What the top bar holds

Menu, project name (users need to know where they are), undo, redo, the **toolbar**, the action drawer. Transport controls (play/stop/record) are in the **bottom bar** — the thumb zone, and they are high-frequency operations. Undo/redo stay in the top bar because they relate directly to "the thing I just did" and must be visible at a glance; all other low-frequency actions go into the drawer (one tap buys not occupying permanent space).

## Why the "toolbar" entry must exist

The bottom bar only has the four transport items, and the drawer only holds actions from `ACTION_META` — both **do not contain** the toolbar switches (auto-scroll / ripple / snap / drag direction / parameter editor follows playhead…). Without it, these features have neither a button nor an action on the phone: the user report "mobile still can't access most toolbar functions, such as auto-scroll" was exactly this broken link.

## Why the bottom bar also has a modifier-key row

See `ModifierRail`: without it, slip editing / copy-drag / range selection are completely unreachable on mobile.

## Why there is also a "Menu" button

The drawer can only hold the **actions** in `ACTION_META`. The desktop menu has a large batch of entries that are **not actions**: settings dialogs (appearance, shortcuts, snap grid, parameter blocks…), logs and diagnostics under Help, and the whole window-management set "View → Window / Layout". These previously had **no entry at all** on mobile — not greyed out, nonexistent. The menu button reconnects them as they are: it renders the same `MenuBar` (see `AppChrome`), so there is no "second menu definition" and no drift that comes with it.
