# menuDismissStack.ts

Source: `frontend/src/ui/menuDismissStack.ts`

The menu dismiss layer stack.

## The problem it solves

"A menu holding another menu's trigger" is not a hypothetical scenario: the "⋯" overflow menu of the parameter editor toolbar holds two components, `ReferenceTrackGroup` / `ChildPitchGroup`, each with its own dropdown. When the inner dropdown is opened and one of its entries is clicked, **the outer menu closes first** — because the outer one decides "the click is outside the menu" by looking only at its own DOM subtree, while the inner panel is an independent node portalled to body.

Radix solves this with the layer stack of `DismissableLayer`. Our primitives have no layer stack, so "nested menus" would certainly regress after migration. This module adds that layer, with the same semantics as Radix:

**When a click lands somewhere, only layers "shallower than the deepest layer containing that place" are closed.**

That is: a click inside the inner menu → the outer one does not move; a click outside all menus → all close.

## Why module-level and not Context

The layer stack is **across portals**: the inner panel is mounted under body and has no DOM or React parent-child relationship with the outer menu (that is exactly the problem). Context cannot pass through, and "who is on top" is a global fact. It mirrors the `menuStack` of `useMenuKeyboard` (keyboard ownership): one manages which menu gets the keys, the other manages which one a click closes.
