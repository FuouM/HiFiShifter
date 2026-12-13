# nativeSelectionGuards.ts

Source: `frontend/src/utils/nativeSelectionGuards.ts`

Admission checks for WebView native selection / dragging.

## Background

This is a DAW-style application: by default **text cannot be selected anywhere on the page** (see `body * { user-select: none }` in index.css), and only editable controls and surfaces that explicitly declare `data-hs-selectable="true"` are let through. The App installs three guards on document:

- `selectstart` → `preventDefault()` if not allowed;
- `pointerdown` / `mouseup` → clear an already formed selection if not allowed;
- `dragstart` → block native dragging if not allowed.

## Why "text nodes" need special handling here

The **target of `selectstart` is a text node** (nodeType 3), not an element — this is browser spec behaviour. The earlier implementation used the target directly as an Element:

```js
const tag = (el.tagName ?? "").toLowerCase();   // text node → ""
if (el.isContentEditable) return true;          // text node → undefined
return el.closest?.(...) != null;               // text node has no closest → false
```

So "selecting text inside a contenteditable" was judged "not selectable", `selectstart` was preventDefault-ed, and the selection was cleared by the mouseup guard — showing up as **in the rich-text editor, text could neither be selected by dragging nor would clicking text place the caret**.

The old notebook used a `<textarea>`, whose `selectstart` target is the textarea element itself (hitting the `tag === "textarea"` branch), so the problem was never exposed; the rich-text editor is the **first contenteditable** in the app, and stepped right on it.

The fix: every check first normalises the target into an element (for a text node take `parentElement`), then does the later checks. This is engine-independent and does not depend on the special behaviour of contenteditable in each engine.
