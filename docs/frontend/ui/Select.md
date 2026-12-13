# Select.tsx

Source: `frontend/src/ui/Select.tsx`

Dropdown select primitive — the **only** implementation of ComboBox.

## What it builds in

The audit found that of 65 Radix `Select.Root` only 36 (55%) had wired the wheel, and the other 29 (7 in recording settings, 10 in notebook settings, 4 in render cache, 3 in snap settings…) **did not wire it at all**. The reason is that the wheel is not a built-in capability of `Select`; every call site must write `onWheel` itself and find the options list itself — forgetting is the norm.

This component builds the wheel in: the caller gives `options`, wheel item switching takes effect automatically, and `useNonPassiveWheel` ensures it does not scroll ancestor containers along.

## Why options is an array and not children

Wheel switching needs to know "what the next option is", while children are a React node tree and cannot yield an ordered list of values. `options` takes on both rendering and switching, so the two cannot disagree.
