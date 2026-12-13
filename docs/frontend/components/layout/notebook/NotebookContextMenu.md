# NotebookContextMenu.tsx

Source: `frontend/src/components/layout/notebook/NotebookContextMenu.tsx`

The **surface** of the notebook context menu.

The shell layer (position clamping / outside click and Esc to close / arrow keys and Home/End navigation / layering and role) is delegated entirely to the shared primitive `AppContextMenu` (see src/ui/Menu.tsx); the menu **contents** are decided by `notebookMenu.ts`. This file does only one thing: mount the menu on `document.body`.

## Why a portal is mandatory

A menu left inside the layout box that triggered it gets clipped by any `overflow: hidden` along the way. The notebook body is wrapped in `.hs-scroll-gutter` (`overflow: auto`), and a card menu has to pass through several more layers — once mounted on body none of these affect it. `designSystemGates.test.ts` also writes this down as a gate (a file that renders an `hs-menu` shell must contain `createPortal(`).

## No `floating`

That is the contract for "floating menus attached to the timeline / a clip", which has three independent readers (the hover suppression of `AppTooltip`, the inline-edit blur commit of `TimelinePanel`, and the badge-edit guard of `ClipHeader`). The notebook is an ordinary panel; applying it would only cause collateral damage.

## Item type is `AppMenuItemSpec` directly

There used to be a narrower local `NotebookMenuItem` here (lacking `icon` / `checked` / `tooltip` / `heading` / `ariaLabel`), and the context menu needs exactly the latter four — wrapping once more would only make "what can be expressed" depend on where it is wrapped. The primitive's type is used directly, so callers match the documented examples of `AppContextMenu` exactly.
