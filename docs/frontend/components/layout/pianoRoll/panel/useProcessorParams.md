# useProcessorParams.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useProcessorParams.ts`

Vocoder **parameter descriptors**, plus the "current parameter"'s range / default value / quantize unit / labels.

These values share one source of truth: the parameter descriptor list the backend returns per algorithm (`paramsApi.getProcessorParams`). Almost everything parameter-related in the panel is derived from here:

- `orderedProcessorParams`: the order of toolbar buttons (pitch → algorithm params → volume/pan);
- `currentParamRange` / `currentParamDefaultValue` / `currentParamQuantizeUnit`: the current parameter's limits, default value and drag quantization step (used by selection snapping, double-click reset and wheel stepping);
- `getProcessorParamLabel` / `getProcessorParamShortLabel` / `getStaticOptionLabel`: three i18n mappings (full name for the ToolTip, short label for the button, static enum values for option text);
- `handleStaticParamChange`: write-back of static enum parameters (fire-and-forget, failures must be handled as a fallback).

## Why state moves along too

The three pieces of state `processorParams` / `processorStaticParams` / `processorStaticValues` have a single writer (the effect below that refetches per algo), and all readers are in the same derivation chain. Leaving state in the panel and moving only the derived values would make "who is responsible for clearing the viewport when the algorithm switches" blurry again — which was exactly where this code used to go wrong most easily (a viewport left over from the old algorithm would draw the new parameter in the wrong vertical range).
