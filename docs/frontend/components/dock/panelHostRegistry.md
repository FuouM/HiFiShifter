# panelHostRegistry.ts

Source: `frontend/src/components/dock/panelHostRegistry.ts`

Registry of panel DOM hosts — the key to the dock system "not remounting".

## Problem to solve

The timeline track area uses the WebGL2 self-drawn kernel (`timelineKernelHost`). If a dock rearrangement makes React unmount and remount this component, the cost is: the GL context is destroyed and rebuilt, the waveform mipmap cache is entirely invalidated, scroll position and zoom are lost, and the user sees seconds of stutter. The parameter editor is the same (it has its own retry-convergence loop).

## Solution

Each window's React subtree is mounted **only once globally**, rendering into a `<div>` created and moved around by this module. When the layout tree changes, only this div is `appendChild`ed into the new slot — the React component never unmounts, so the GL context, scroll position and internal state all survive. Because the node moves together with its `data-hs-surface`, the nearest-ancestor resolution of `closest()` in `uiFocus/focusSurface` also stays naturally correct.

## Why the parking area keeps its size

The hosts of inactive tabs are moved into a parking area. If the parking area used `display:none`, the panel's `clientWidth` would become 0 and ResizeObserver would report 0×0 — the kernel would compute the scroll range and minimum zoom for a 0 viewport and easily produce degenerate values. So the parking area is placed outside the viewport (`left:-20000px`) and the host is given its **last measured size**, so the panel always sees a sensible size; `visibility:hidden` ensures it takes no part in painting.
