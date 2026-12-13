# stretchParams.ts

Source: `frontend/src/components/layout/timeline/hooks/stretchParams.ts`

The shared entry for "parameter-line time-domain mapping" after a stretch.

## Main content

Hands the parameter-line time-domain mapping for one (or a batch of) stretch operation(s) to the backend: `stretchTrackLinkedParams(trackId, mappings, false)`.

## Why a separate module

This logic used to exist only inside the old implementation's `useEditDrag`. The render kernel's "Alt + drag edge = stretch" needs the **same** semantics (when parameter lines are locked, map the curve from the old time range to the new range). If the kernel side wrote its own, the two render paths would show different curve positions when "lock parameter lines" is on, and the difference is visible only in the parameter editor, which is very hard to attribute.

## Why the mapping is done by the backend

The backend handles in one go the pitch (when edited by the user), the tension, and all automation curves that exist on that root track (volume / breath / sub-track offset, etc., whether or not the parameter is active in the UI or has data). The early frontend implementation mapped only pitch + tension, leaving the other parameter lines at their old positions after a stretch.

## Relation to other modules

- Upstream: `useEditDrag` (old implementation drag finish) and `TimelinePanel` (kernel gesture finish).
- Dependency: `paramsApi` from `services/api`.
