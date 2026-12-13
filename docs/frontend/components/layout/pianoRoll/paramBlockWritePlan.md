# paramBlockWritePlan.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockWritePlan.ts`

The "plan" for parameter-block writes.

## Why this layer is needed

The backend `set_param_block_edits` CAS validates the edit-set generation, the curve generation and the geometry signature together. If the frontend **reads the baseline first and writes afterwards**, any other write in between makes the baseline stale. In the old implementation this read-write spanned two queues that did not know each other (`queues` of `useParamBlockPersistence` and the panel's `paramBlockCommitQueueRef`), so the interleaving was structural, not a probabilistic event — what the user saw was "parameter block operation failed still occurs with some probability in various editing scenarios".

Now "read baseline → compute patch → write" runs as a whole in **the same queue slot**, and what the slot runs is `prepare()`: it can be invoked once more at any time, equivalent to "re-read the world and recompute the patch for the same intent". So the correct fix for conflicts (re-basing) needs no second copy of the logic in callers.

## What it does not do

It does not queue, send IPC, or know React. The queue and IPC are in `useParamBlockPersistence.commitPlan`.

## Symptoms of violating the boundary

- Reading the baseline outside `prepare()` and stuffing it into `state` / `patches`: conflicts become the norm again;
- Giving `prepare()` cross-call side effects (e.g. `+1` to some counter each time): re-basing applies them repeatedly;
- Calling `commitPlan` inside `prepare()`: waiting on itself, the write hangs forever.
