# useParamBlockTransitionPersistence.ts

Source: `frontend/src/components/layout/pianoRoll/panel/useParamBlockTransitionPersistence.ts`

Parameter-block transition persistence.

Split out of `usePianoRollPanelModel`: committing a transition handle involves layout, curve patches, the authoritative watermark and visual-preview ownership at once, and keeping them in one hook is easier to audit than letting the panel model keep bloating. Only two stable entries are exposed: layout transition / Pitch curve transition.

## Key constraint

A commit carrying curve patches must carry `expectedCurveRevision`; otherwise the backend rejects the whole transaction with `Conflict: parameter curve changed`.

## Why the baseline read is inside the queue slot

The curve generation is a process-global counter, and any unrelated write advances it. The old implementation first `fetchFullResCurve`d to get the authority and then called `commit` to queue; with any other write in between, this transition would inevitably fail with a `curve` conflict — and the old retry merely replayed the same authority unchanged, so retrying could not save it either. Now the whole sequence (read baseline → compute patch → write) is inside the slot of `commitPlan`, and on conflict the queue calls `prepare` once more to re-base.

## Symptom of violating the boundary

Moving the read back outside the slot ⇒ dragging a transition handle right after dragging a block occasionally gives "parameter block operation failed".
