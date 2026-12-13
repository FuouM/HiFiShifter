# playheadElements.ts

Source: `frontend/src/components/layout/renderKernel/playheadElements.ts`

Playhead element writer — writes the **same viewport left edge** into the playhead's vertical line and inverted triangle.

## The three real defects it solves

1. **Elements lose sync after being rebuilt** (the cause of "the inverted triangle stays at the project start and does not move"). Per-frame `style` writes must be deduplicated, but using only "whether the position changed" as the key misses one class of case: the element is rebuilt while the playhead is **stationary** (dock re-layout moves the DOM, the view / ruler subtree is remounted). The new element has no `left`, and the position equals the last written one ⇒ judged "no need to write" ⇒ the element stays at its static position (left edge = project start) and **never moves** until the playhead moves again. So the dedup key is "**element identity** + position".

2. **One element is deduplicated and the other loses sync along with it.** The triangle's write used to be nested inside the line's dedup branch, so when the line was skipped the triangle was skipped too. Here each element occupies its own slot (`slot`), independent of the others.

3. **Write conventions were scattered.** The ruler line wrote `style.left` and the track-area body line wrote `style.transform`, each converting separately. This module accepts only the **already computed viewport left edge**; the conversion remains solely the responsibility of `playheadLineLeftPx` (see `playheadLine.test.ts`).

Special note: the one-time fallback write at panel mount is not under this writer's jurisdiction — the host's slot cache is empty on the first frame, so it necessarily corrects unconditionally once, and therefore the case "the fallback value is taken as already written and never corrected" does not exist.
