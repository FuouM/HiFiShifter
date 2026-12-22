# SlotText.tsx

Source: `frontend/src/ui/SlotText.tsx`

Fixed-slot readout — text whose digits change frame by frame must use this instead of natural width.

## What it solves

For readouts such as time, capture timers and recording countdowns, every extra digit makes the whole text wider; placed in a shrink-0 toolbar group, the group width changes with the content and all the controls after it move together. The human eye reads this as "the whole menu is shaking", not "the number got longer".

## Approach

Consecutive digits are split into equal-width slots, and a piece of **hidden reserve text** measures the longest width with the real font; the container always reserves space for the longest text. Digits change only within their slots, while non-digit characters (decimal point, colon, minus sign, unit) keep natural width, so "12.3s" and "9.9s" have exactly the same total width.

## Why tabular-nums alone is not enough

Tabular digits only make each digit equal in width; they do not reserve space for "digit counts that may appear in the future", and going from 1 digit to 2 still widens the container. Slots + reserveText are what actually pin the width down.
