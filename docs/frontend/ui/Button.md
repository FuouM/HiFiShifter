# Button.tsx

Source: `frontend/src/ui/Button.tsx`

Button primitive — the **only** source of button appearance in the whole app.

## Why it is needed

An audit counted: 133 `<Button>`, 32 `<IconButton>`, 97 bare `<button>` across the repo. Most of these call sites are really repeating the same thing — "a grey secondary button" (`size="1" variant="soft" color="gray"`, 83 times), "an accent-colour confirm button" (a bare `<Button>`, relying on Radix's default solid+accent), "a toggle button" (`variant={on ? "solid" : "ghost"}`, about 20 places, scattered as ternaries).

Repetition itself is not the problem; **drift is**: the same semantics written as different variant combinations in different files, so there appeared `variant="surface"` used only once, `size="2"` used only 4 times, and one-off exceptions such as `AboutDialog` putting a secondary action to the left of Cancel. Once the semantics are gathered into `intent`, callers no longer need to know Radix's variant vocabulary, and so cannot write new exceptions.

## Why not a single "control base class"

Metrics (tokens), interaction protocol (composition shell) and visual state (this layer) change at frequencies an order of magnitude apart. Mixed into one base class, changing any layer forces the other two to move too. This layer is responsible only for the third.

## Significance for the extension API

This file is also the visual contract for third-party controls: using `AppButton` automatically follows the theme and size system; if one insists on building one's own button, consuming the `--qt-*` tokens also inherits the theme (see the metric token block of `src/index.css`).
