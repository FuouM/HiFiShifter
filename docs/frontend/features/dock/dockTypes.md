# dockTypes.ts

Source: `frontend/src/features/dock/dockTypes.ts`

Type definitions of the docking form system.

## Why the layout model is a binary tree + tab groups

Every container rectangle is either cut into two halves by a split line (`split`), or is a group of forms sharing the same rectangle as tabs (`tabset`). This exactly covers the mental model of REAPER / VEGAS / VS Code users: arbitrarily nested splits + arbitrarily merged tabs, while the model itself is small enough to be serialized, validated and restored as a whole.

## Why form state is separate from the layout tree

The tree records only "which forms are in which tab group, in what order"; the form's identity, title, floating geometry and panel-private props all live in `forms`. Thus:

- closing a form = removing it from the tree, the `forms` record stays → title and props are still there on reopening;
- floating = it is not in the tree, `float` holds geometry → tree operations need not know floating exists at all;
- visibility is **derived** (in the tree ∨ has floating geometry), with no redundant boolean stored, so a self-contradictory state like "the tree says it is in group A, the flag says it is hidden" cannot occur.

## Why the layout tree is the persisted format itself

`DockLayout` is directly the JSON written to disk — when an API is opened up later, the JSON the user gets is the same as the internal state, with no second schema and the conversion/drift problems that come with it.
