# mobileMenuSheet.ts

Source: `frontend/src/shell/mobileMenuSheet.ts`

Close criterion of the mobile "Menu" sheet: after tapping an item, should the whole layer collapse.

## Why a criterion and not "close on any tap"

There are three kinds of entries in the menu, and their behavior must differ:

1. **Ordinary items** (open a dialog, toggle a display item) — the result is elsewhere (a portaled dialog or the canvas); continuing to cover it with a full-screen sheet would only block what the user just opened, so it must close;
2. **Submenu triggers** (View → Window / Layout, recent projects, stretch algorithm…) — they only expand the next level. Closing the sheet would hide the level just expanded, and the user could never tap it;
3. **Disabled items** — tapping does nothing; closing the sheet would be "one tap and the menu is gone", and the user would think they mis-tapped.

## Why a DOM criterion and not each menu item declaring itself

The menu items come from `MenuBar` (dozens of `DropdownMenu.Item`s); adding a parameter to them means editing every place once, and new items miss it by default. Radix already writes the semantics on the DOM: `role="menuitem*"` is an entry, `aria-haspopup="menu"` is a submenu trigger, `data-disabled` is disabled. Reading these three is enough, without changing the menu itself.

## Why listen on document and not the sheet's onClick

The menu content is **portaled to body** by Radix and is not in the sheet's DOM subtree at all — a handler on the sheet would not receive clicks inside second-level menus ("View → Layout → Reset layout" is exactly this kind of three-level path).
