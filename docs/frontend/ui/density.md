# density.ts

Source: `frontend/src/ui/density.ts`

Control density — declared by the **container**, read by the controls.

## Why it is needed

The previous round took the size decision away from callers and gave it to the primitives' fixed defaults — so `AppSelect` had no `size`, and 12 dropdowns that were originally `size="1"` (24px) all grew to Radix's default `size="2"` (32px), some of them sitting in rows 22px tall (file browser, quick search, track header), visually overflowing the row; `AppNumberField` squeezed 13 originally full-width fields into 72px little boxes.

"Leaving the choice to the caller" and "leaving the choice to a primitive's hard-coded default" are two sides of the same mistake. The correct form is **to let the context decide**: a control does not need to ask itself how big it should be, it only needs to know "where am I".

| Provider                      | Density   | Effect                                                          |
| ----------------------------- | --------- | --------------------------------------------------------------- |
| Body of `AppDialog`           | `form`    | controls 32px; number fields fill the control column by default |
| `AppToolbar` / `PanelToolbar` | `compact` | controls 24px; number fields default to 72px                    |
| Touch input (any container)   | `touch`   | controls 44px; number fields fill (see below)                   |

## Why the default is `form`

Most value controls are in dialog forms; compact surfaces (toolbars) are the minority and all have an explicit container that can declare it. The default takes the majority, and the minority declare explicitly.

## Why `touch` is "raise everything" and not "a fourth density"

44px on touch is a **floor**, not a style: a 24px button cannot be hit under a finger, and "this panel is compact so 24px is OK" does not hold on touch — when space is insufficient the layout should change (collapse, wrap, drawer), not shrink the target. So under the touch form, `compact` and `form` **both** resolve to `touch`.
