# vibratoExtract.ts

Source: `frontend/src/features/vibrato/vibratoExtract.ts`

**Reverse-derive** a vibrato preset from an existing curve.

## Purpose

After the user hand-draws (or imports with another tool) a vibrato they are happy with, they no longer need to guess at five numbers to reproduce it — fit this curve directly into a preset, then fine-tune it in the preset editor. This is the "manual drawing → preset" path.

## Algorithm order

Detrend → measure period → measure depth → fold out a single-cycle waveform → measure envelope and irregularity. Every step uses only the earlier results, so a failure at any step can give a **specific reason** instead of a vague "not recognized".

## Why fold out a sample table and not just pick a shape

Hand-drawn vibrato is often not strictly sinusoidal; averaging the actual cycle and storing it as a `table` is far more faithful than forcing the "nearest shape". At the same time a shape hint is still given (the parametric shape with the highest correlation), so that the user can switch to a parametric one with one click.
