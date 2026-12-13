# ToolFamilyButton.tsx

Source: `frontend/src/components/layout/pianoRoll/panel/ToolFamilyButton.tsx`

The **tool-family button** shell of the parameter editor toolbar.

The select family and the draw family share the same 24px icon button: current sub-mode icon + small triangle at the bottom right (hinting "other modes of the same family exist") + a toggleable active state. Left click executes the family's default action, and right click lets the caller open the family's mode menu.

## Why the structure is extracted

The select family and the draw family must be isomorphic. Previously block editing was made a 50px parameter pill, and one could read "it is not a tool" just from the toolbar; with the shared button extracted, the visuals, hit area and accessibility semantics of the two slots are guaranteed by the same code and cannot drift again.

## The small triangle is now drawn by `AppIconButton`'s `menuCaret`

"This button also has a right-click menu" is an interaction protocol, not a decoration unique to tool families — the main toolbar's "auto scroll" and "ripple edit" use the same mark. This component only declares it.
