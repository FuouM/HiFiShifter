# ripplePreview.ts

Source: `frontend/src/features/session/ripplePreview.ts`

Live ripple-editing (auto follow) preview helper.

## Design

The backend is the only source of truth for ripple at edit commit (`commands/timeline.rs` → `state.rs::ripple_shift_clips`). During a drag it is impossible to go through IPC every frame (too much latency, the full timeline payload is too heavy), so the frontend does an **optimistic preview** with the same algorithm as in this file: the following clips "after the edit point" are updated in real time by a uniform shift, so the user sees the ripple effect during the drag like in REAPER; on release the authoritative backend result (the fulfilled handlers of `moveClipRemote / moveClipsRemote / setClipStateRemote / setClipsStateBulkRemote` in `sessionSlice` all apply with `force`) overrides and corrects it to the exact position consistent with the backend.

The judgement on both sides must stay consistent with the backend, to avoid a jump at "preview → commit":

- exclude the edited set;
- `track` mode: take only the following clips on the edited clips' **original track**; `all` mode: all tracks; `off`: none;
- take only following clips whose **initial start >= the ripple origin** (the earliest start of the edited clips);
- shift amount = right-edge displacement (for a move, the drag displacement; for a right-edge resize, the length change).

## Why the entry takes `session` and not "clip array + mode"

The effective mode is folded from "switch × direction" (see `./rippleMode`). Letting callers fold it themselves means copying the same formula into two gesture files — one wrong cell and preview and commit push with different semantics. By taking the whole session slice, the folding happens once, inside this function.
