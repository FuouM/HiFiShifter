# clipboardPreviewSync.ts

Source: `frontend/src/components/layout/pianoRoll/clipboardPreviewSync.ts`

Alignment-slot strategy for the clipboard preview cache.

## Why it is needed

The parameter editor's clipboard preview draws **the data a paste would drop** (see `clipboardPreviewSpans`), so its data source must match paste: the **system slot** is authoritative, not "whatever this panel last copied". When the slot is wholly replaced by another surface, `hifi:clipboardReplaced` is dispatched (timeline Clip copy, the scratchpad block's "restore to clipboard"); the internal cache must then be re-aligned with the slot.

### Clear-only-without-read was a gap

At that time, receiving the event only cleared the cache. The timeline Clip copy scenario looked fine (the slot indeed no longer holds param-line data), but when a **param-line** payload was restored from the scratchpad, pasteable data sat in the slot while the preview stayed blank: the user could paste, but could not see what would be pasted.

## Why a factory rather than a pure function

Alignment reads the system clipboard (async), and the slot can be replaced in quick succession. If an earlier read returns after a later one, it would overwrite the preview with **stale slot content**, directly violating the "clipboard keeps only the last item" discipline. So this module holds a monotonic token, accepts only the result of the last request, and allows cancellation on unmount. This race rule is pure logic; keeping it in its own module makes it unit-testable (the panel component itself cannot be unit-tested).
