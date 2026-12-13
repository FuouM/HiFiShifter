# paramBlockCreateWritePlan.ts

Source: `frontend/src/components/layout/pianoRoll/panel/paramBlockCreateWritePlan.ts`

The **write plan** for creating a new block (the prepare phase inside a queue slot).

## Why a separate file

This logic reads the full-resolution curve, computes the patch and picks the authority — it has nothing to do with the gesture state machine and depends only on a few snapshot values. Keeping it in the panel model would let that file keep bloating, and would make "does the baseline read happen inside or outside the queue slot" hard to audit.

## Why the read is here too

Read and write must be in the same queue slot; otherwise `param_curve_revision` gets advanced by someone else between the two, and this commit's `expectedCurveRevision` is immediately stale — the old implementation turned "create block" into a probabilistic failure exactly this way. On conflict the write queue calls `prepare` **once more**, which is the rebase.

## Three branches (one-to-one with the old implementation, must not be merged)

1. No curve window ⇒ pure layout commit (the block must be persisted, otherwise it is silent data loss);
2. A curve but no block layer (`layoutBasis === null`) ⇒ write only the curve (no CAS), still going through the queue because it also advances the curve generation;
3. Normal ⇒ layout + curve patch + authority committed at once.
