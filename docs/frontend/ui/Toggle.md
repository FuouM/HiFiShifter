# Toggle.tsx

Source: `frontend/src/ui/Toggle.tsx`

Boolean control primitives: `AppCheckbox` and `AppSwitch`.

## Why Radix's Checkbox / Switch are no longer used

Their appearance comes from SoulWindow's `.sw-check-input` and `.ds-switch` (see the components layer of `soulwindow/css`), belonging to the same WinForms-style set of controls as buttons and segmented switches. The Radix versions bring their own set of corner radii and accent colours, which, placed together with the surrounding SoulWindow controls, would look like not the same application.

## The contract stays consistent with Radix

The names and semantics of `checked` / `onCheckedChange` / `disabled` / `id` / `aria-label` follow Radix, and callers only need to change the component name:

- The checkbox is a native `<input type="checkbox">` (`appearance: none`), so placed inside a `<label>` clicking the text toggles it, and `id` + `htmlFor` also work as usual;
- The switch is a `<button role="switch" aria-checked>`, with the same accessible structure as Radix.
