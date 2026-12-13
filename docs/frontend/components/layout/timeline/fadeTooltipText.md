# fadeTooltipText.ts

Source: `frontend/src/components/layout/timeline/fadeTooltipText.ts`

Shared content assembly for fade in/out editing hover tooltips.

## Where it is used

Envelope line hit blocks, the vertical edge line of the fade region, overlap-region fade controls, the intersection grip: every hover target that "can be regarded as editing the fade in/out envelope". Both sides share the same information structure:

```
{fade-in|fade-out} type: {REAPER curve icon}
Length: {main time unit}[ / {secondary time unit}][ [±offset]]   <- relative duration (zero base point)
Curvature: {±0.00}[ [±delta]]
```

## Two versions

- `buildSingleFadeInfoText` / `buildCrossfadeGripInfoText`: plain text, written to the element's `data-tooltip` attribute (the regular AppTooltipProvider path);
- `buildSingleFadeInfoContent` / `buildCrossfadeGripInfoContent`: ReactNode version, where the type row uses the FadeShapeIcon inline SVG icon instead of a text name. Registered via `publishFadeRichTooltip` into AppTooltipProvider's rich-content table; the element itself carries a `data-hs-rich-tooltip` marker so hovering can hit it.

**The rich version is published every frame during dragging** (the panel's fade preview callback): once `delta` is passed in, the length and curvature rows each get an extra `[±delta]`, and the readout updates live with the pointer. This is the same trade-off as the snap offset / gain knob.

Length formatting goes through `timeValueText.formatDurationText` (relative duration, no project-origin offset; the main/secondary units come from the timeline display settings).

## Why the plugin also has these three rows

The plugin (new-axis host) once replaced them with "REAPER c=… S=…" plus a sentence "HiFiShifter schematic curve; the sound is controlled by REAPER". That is a readout **for implementers** and is of no use to the user: they do not know what `c`/`S` are, nor what to do with them. In the plugin a fade is likewise the three quantities "shape + length + curvature", with the same wording as the standalone app (`hostFadeDisplayShape` translates the host's two axes into the name of the curve family on the canvas).
