# TimelineKernelView.tsx

Source: `frontend/src/components/layout/timeline/kernel/TimelineKernelView.tsx`

Timeline render kernel · React shell.

## Main content

The React shell that hosts the new kernel: provides the container / canvas / self-drawn scrollbar DOM, feeds session data and keybindings to the imperative host (`createTimelineKernelHost`) as "mirror refs", and hands the external elements **kept as DOM** (ruler / track headers / playhead, etc.) to the host to be synchronized inside rAF. The playhead position is additionally injected into the host as a live getter (`getPlayheadSec`): the mirror lags one commit behind and only the getter reads the current frame's true value (see `readPlayheadSec`).

## Purpose

React does only three things: provide the DOM, provide low-frequency data, and receive low-frequency callbacks (row height / zoom / scene dirty marking). High-frequency scrolling, rendering and DOM synchronization are all done by the host inside rAF, without going through React. The host handle is leaked to the panel through `hostRef`, for the playhead bridge to request a repaint every frame (`invalidatePlayhead`: a mirror change does not automatically mark dirty).

## Relation to other modules

- Upstream: `TimelinePanel` renders this component when the switch is on (replacing the old track area).
- Downstream: `host/timelineKernelHost` holds all GL and input resources.
- Data: `useAppSelector` reads the session (tracks / clips / grid parameters / theme) and keybindings (wheel gesture semantics).

## Boundary (why the ruler and track headers are not self-drawn)

The ruler (including the Tempo Map row) and the left track headers are heavily interactive, low-frequency DOM subtrees: moving them into the canvas would mean rewriting Tempo flag dragging, inline editing, the context menu and the level meters. Here only the part that "follows the viewport" is reduced to one transform / scrollTop write per frame. The cost is independent of the number of layers, and the visuals are naturally identical to the old implementation. The track area (grid / clips / waveforms / interaction) is where the scrolling performance bottleneck lies, and it is self-drawn by the kernel.
