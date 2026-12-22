# paramBlockCommitPolicy.ts

Source: `frontend/src/components/layout/pianoRoll/paramBlockCommitPolicy.ts`

Parameter-block commit contract.

## Why it is needed

For any non-empty `curve_patches`, the backend `set_param_block_edits` requires `expected_curve_revision == the current authoritative curve revision`, otherwise the whole transaction returns `Conflict: parameter curve changed`. The frontend once wrote `expectedCurveRevision` as an optional positional parameter, and both the transition handle and the amplitude commit forgot to pass it, so "every operation failed". This module upgrades "a curve patch requires an authoritative revision" from a comment convention to a runtime guard.

## Call relationships

- `useParamBlockPersistence.commit` calls `assertCurveCommitAuthority` at its entry;
- Transition, amplitude, create, block drag and all other paths carrying patches take their types from here;
- Pure layout commits without patches may still omit the authority.
