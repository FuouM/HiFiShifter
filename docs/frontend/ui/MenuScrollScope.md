# MenuScrollScope.tsx

Source: `frontend/src/ui/MenuScrollScope.tsx`

The **scroll scope** of menus: two sticky hint rows + a content container + an auto-scroll controller.

## Why menus have no scrollbar

A menu is a transient surface, and a scrollbar is a resident mechanical device. It also steals width (a native bar is 10px): when it appears, the content's right edge shifts left as a whole, and right-aligned shortcut columns are instantly not in the same column. And the semantics it gives are only "can scroll", not "how many items remain in this direction".

The replacement is two **gradient + triangle** hint rows: content dissolves into the menu background colour at the edge (this is the grammar of "more below"), with a small arrow in the middle (the grammar of "can scroll"). Hover scrolls slowly, click pages, long-press scrolls fast.

## Why the hint rows are `position: sticky`

They must be pinned to the scroll viewport edge and yet not move with the content. Building it as "shell + inner viewport + sibling hint rows" would add a layer of structure to **every** menu surface, and add a "content change → hint row recompute" chain; sticky needs only two zero-height elements, measured at zero layout cost (`scrollHeight` 574 → 574), pins to the edge precisely, and pseudo-element hit testing works.

## Why the shell's `padding` moved to the content layer

The constraint box of sticky is the parent's **content box**: if the shell kept 4px padding, the hint rows would be inset 4px with it, leaving a strip of blank at the edge not covered by the gradient.

## Why visibility is written on the hint row itself

A sub-panel is a DOM descendant of the parent shell. Writing the state on the ancestor shell would make "the parent menu is scrolling" light up "the sub-panel's hint rows" as well — the hint rows of the two levels should not be linked.
