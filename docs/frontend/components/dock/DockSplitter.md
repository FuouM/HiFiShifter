# DockSplitter.tsx

Source: `frontend/src/components/dock/DockSplitter.tsx`

Splitter: converts pointer displacement into "target sizes of both sides" and hands them to `DockSplit` to apply the styles.

## Why the styles are not written here

The styles written directly during a drag must be **exactly identical** to the styles React finally writes. Otherwise React's diff update (it only writes properties that changed) fights the direct writes: once, on release, `style.flex = ""` cleared the inline style; the cleared `flex-basis` fell back to `auto`, while React only rewrote `flexGrow`, ending up with `flex: <ratio> 1 auto` — not proportional distribution, so the divider "was dragged but did not take effect correctly". The style rules (including `paneStyle`) belong to `DockSplit`, so it does the writing; this file only reports target sizes.

## Why only the DOM is changed while dragging

Same strategy as the repo's existing timeline / parameter-editor splitters: going through React every frame would re-render the whole dock tree. The sizes enter Redux only on release.
