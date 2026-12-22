# nativeScrollApply.ts

Source: `frontend/src/components/layout/timeline/runtime/nativeScrollApply.ts`

The "read back after write" helper for native scroll writes.

The `scrollLeft` of the native scroller is the only source of truth for the timeline's horizontal coordinate: the DOM content layers (Clip selection boxes, playhead, grid) follow it directly, and the sticky canvas layer (Clip bodies / waveforms) follows the value synchronized out through the viewport bus. The requested value written is not reliable: the browser clamps it to the actual scrollable range, quantizes it to physical pixels, and scroll anchoring may correct the offset again after layout. If the "requested value" were broadcast as the effective value, the canvas layer would be misaligned with the native DOM layer, manifesting as the Clip drifting away from its selection box.

Therefore all programmatic writes must go through this function: right after writing, read back the offset the browser actually accepted, and all later synchronization (ruler transform / viewport bus / React state) uses the read-back value.
