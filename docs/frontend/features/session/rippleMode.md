# rippleMode.ts

Source: `frontend/src/features/session/rippleMode.ts`

The **mode vocabulary** of ripple editing (auto follow) — pure functions, no DOM, no React.

## Main contents

- `RippleScope` / `RIPPLE_SCOPES`: the two user-selectable **directions** (per track / all tracks);
- `RippleMode`: the three **effective modes** the engine recognizes (off / track / all);
- `resolveRippleMode`: folds "switch × direction" into the effective mode;
- `hydrateRippleState`: folds persisted settings (including the old three-value encoding) back into switch and direction.

## Why distinguish "direction" from "mode"

The old version stuffed switch and direction into one three-value string `rippleMode: "off" | "track" | "all"`, so toolbar left-click could only cycle among the three — to turn it off from "all tracks" one had to go around to "per track" first. Now it is split into two **orthogonal** axes (isomorphic to the adjacent "auto scroll"):

- the switch (`rippleEnabled`) decides "whether to follow";
- the direction (`rippleScope`) decides "follow whom", and **remembers** the last chosen direction even while off.

The engine side does not need to know this split: it eats only `RippleMode`, folded by `resolveRippleMode`.

## Relation to other modules

- Upstream: the ripple button of `ActionBar` (left-click switch / right-click choose direction);
- Downstream: `ripplePreview.buildRippleFollowers` (drag preview) and backend `ripple_settings` (authoritative behavior at commit) — both must get the **same** effective mode, otherwise preview and commit jump;
- Persistence: `SessionState.rippleEnabled` / `rippleScope` → the same-named fields of `UiSettings`.
