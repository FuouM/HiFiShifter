# fadeShapeCycle.ts

Source: `frontend/src/components/layout/timeline/fadeShapeCycle.ts`

The modifier-key check for cycling the fade shape.

## Main content

Decides whether a pointer event satisfies the modifier-key condition for "cycle the fade shape".

## Why a separate module

In the old implementation this logic had **two identical copies** (`OverlapEditLayer` and `FadeHitLayer`), and the kernel needs a third. With three identical checks, if any one is changed you get the hard-to-attribute problem of "the same key works on some fade controls and not on others".

## Rules

The bound modifier keys can come from two places; take their **union**:

- `modifierOnly === true && key === "control" | "alt" | "shift"`: treat a "single key" as the modifier (for example pressing only Ctrl triggers it, no combination needed);
- the `ctrl` / `alt` / `shift` boolean fields: regular combination modifiers.

Modifier keys that are not required **do not take part in the check**. Pressing an extra key must not disable the cycle (otherwise users who habitually hold Ctrl+Shift would think the feature is broken).

## macOS note

The `ctrl` field is handled with "primary modifier" semantics on mac, so in the check `ctrlKey` and `metaKey` are **OR**-ed (both ⌘ and Ctrl count as a hit).
