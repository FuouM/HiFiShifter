# TransportIconButton.tsx

Source: `frontend/src/components/layout/transport/TransportIconButton.tsx`

Transport bar icon button — the **only** primitive for stop / play / record / undo / redo / capture.

## Why it is needed

This row previously mixed three box models:

- Stop was a Radix `Button` (a text button: horizontal padding + 40px width);
- Play was `IconButton variant="solid"` (a square icon button: 28px width);
- Record was an `IconButton` **wrapped by a Box**, also switching between soft / solid.

The user-visible "the record button's red fill is not aligned with the play button" was a direct consequence of these three box models — it is not a color-value problem, and changing only `--red-9` can never fix it.

## Why `fill` and `active` are two dimensions

`fill` is what the button should look like in its **normal state** (the record button is soft red on standby), and `active` is whether it is **at this moment** on (recording is solid red). Fixing the record button to solid earlier, to cure "the red fill is not aligned with the play button", was a misdiagnosis: the misalignment came from the three buttons using three box models (text Button / icon IconButton / Box-wrapped IconButton), unrelated to the soft↔solid fill color. The box-model normalization lives in the `[data-hs-transport-button]` rule in `index.css`, covering all variants, so variants can switch freely while the box does not move.

With these two separated, "standby soft / recording solid" is safe: it only changes the fill color, while width, height, padding and negative margins are all still pinned by that CSS rule.

## Why `data-hs-transport-button` and not a className on every instance

`index.css` has a box-model rule for this attribute, covering **all** variants ghost / soft / solid. Normalizing only ghost (the only rule before) fixes "ghost ↔ solid switching doesn't shake" but leaves "the fill boundaries of soft vs solid are inconsistent" — exactly the 1px the user saw.
