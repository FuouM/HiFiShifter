# timeValueText.ts

Source: `frontend/src/components/layout/timeline/timeValueText.ts`

The **primary/secondary unit** combination for time-quantity tooltips.

## Why a separate module

Displaying "a time quantity in the user's primary/secondary time units" on the timeline was previously written separately in four places:

- `timeFormat.formatFadeLengthTooltip` (fade length)
- the plain-text version and the rich-content version of `TempoMapRulerRow` (verbatim duplicates)
- the Tempo Map change-point tooltip of `TimeRuler`

The criterion `secondary unit !== "none" && secondary unit !== primary unit` and the concatenation `{primary} / {secondary}` were scattered everywhere, and every new UI that "displays a time quantity" would copy it once more. This module is the only landing point of this layer.

## The two kinds of time quantity have **different** semantics and must not be flattened

|           | Duration (zero-based)                             | Position (absolute location)                                      |
| --------- | ------------------------------------------------- | ----------------------------------------------------------------- |
| Examples  | fade length, **snap offset**                      | playhead, Tempo Map change point, **position of the snap offset** |
| Function  | {@link formatDurationText} → `formatDurationUnit` | {@link formatPositionText} → `formatCursorUnit`                   |
| Tempo Map | **not aware**                                     | **aware**                                                         |

- A duration **should not** do Tempo Map piecewise integration: the musical definition of a duration depends on the start point it sits at, while relative-duration UIs always convert statically by the project's global BPM (see the argument in `formatDurationUnit`). So the signature of {@link formatDurationText} **has no** `tempoMap` at all: this cuts off, at the type level, the class of misuse "conveniently displaying an absolute position as a length".
- A position **must** be Tempo Map aware, otherwise it will not match the ruler / cursor display.

@see TimeValueFormatContext
