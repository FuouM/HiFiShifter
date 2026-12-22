# useLogVerbosityMenu.ts

Source: `frontend/src/components/layout/useLogVerbosityMenu.ts`

The "Log verbosity" **submenu** in the Help menu (the only entry).

## Why it was folded into a submenu

Laying four levels flat in the top-level menu lowers information density. It has the same shape as "Options → Inference device": the top level has only one row, a trigger item showing the current value, and when expanded **only the four mutually exclusive levels** appear; no duplicate title, current value, description or separator.

A change writes the level immediately; failure reuses MenuBar's existing setNotice / AppNoticeDialog and rolls the selection back to the original level.

## Why a hook and not a component

What it produces is a block of **menu item data** (a top-level trigger item + four radio items), not an independent menu surface. As a component it could only render as Radix `DropdownMenu.Sub`, so the single "Help menu" would mix two item sources; as a hook it returns `AppMenuItemSpec`, which goes through the same rendering path as other menus — keyboard, scrolling and check semantics are all automatically consistent.
