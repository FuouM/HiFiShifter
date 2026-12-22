# source_direction.rs

Source: `backend/hifishifter-plugin/src/host/reaper/source_direction.rs`

Writes a take's **playback direction** back to REAPER. REAPER has no "reverse setter": reverse is
structure.

REAPER expresses reverse with a `<SOURCE SECTION MODE n>` **wrapper**: a forward `<SOURCE WAVE>` is put
inside a section, `MODE` sets the reverse bit so the section plays backwards, and `PLAYRATE` stays
positive. The encoding details are in `SECTION_MODE_REVERSED` (the real-host value comes from REAPER
7.85's `Item properties: Toggle take reverse`, not from inference).

## Why a module of its own

`host_edit` is the world of per-field setters: it writes numeric values such as `D_POSITION` /
`D_STARTOFFS` and cannot write structure. `item_chunk` rewrites structure, but its job is "swap
identity" (copy/paste). Changing direction is kept apart because it needs to preserve **byte for byte**
everything except the target take: unknown blocks, the opaque state of user plugins, other takes. Any
approach that re-serializes the whole chunk loses them without an error.

## Scope: the one take located by take GUID

The binding between plugin and host item is the take frozen by `HostClipTarget`. On a multi-take item
"change the direction of which take" therefore has a unique answer: the take whose GUID is equal
(parsing in `super::take_chunk`). No unique match is still an **explicit rejection**: a rejection is a
readable error, a wrong guess is project corruption.

## Direction only, not the take's envelope

Measured on a real host (REAPER 7.85): the host's own `Toggle take reverse` changes only `SOFFS` and
the SECTION wrapper, and the `PT` times of `<PITCHENV>` do not change by a single character. The
envelope's horizontal axis is the take's playback time (u = 0 at the in point), and reverse only
changes "which media sample is played", not the coordinate domain. So only the structure is changed
here as well: mirroring the envelope points on the side would turn the user's existing curve upside
down.

## `SECTION_MODE_REVERSED`

Real-host evidence (REAPER 7.85): running the host's own `Item properties: Toggle take reverse`
(command 41051) on an ordinary audio item writes:

```text
SOFFS 26.29858333333333          <- D - forward window end
<SOURCE SECTION
  LENGTH 3                       <- forward window span
  MODE 3
  STARTPOS 0
  OVERLAP 0.01
  <SOURCE WAVE ... >
>
```

`PCM_Source_GetSectionInfo` returns for the four `MODE` values (same chunk, section `STARTPOS 5 /
LENGTH 3`):

| MODE | offs | len | rev |
|------|------|-----|-----|
| 0 | 5 | 3 | false |
| 1 | 0 | whole media | false |
| 2 | 5 | 3 | true |
| 3 | 0 | whole media | true |

So `MODE` is a **bit field**: `1` = "section bounds invalid, use the whole media", `2` = reverse. The code
once wrote `1`, and the host read back a **forward** whole-media section: write -> read -> compare never
agreed, and the user saw "reverse does nothing" (on-site log: `the host did not apply the requested take
direction`).

Reverse is therefore always written in the host's own encoding: `MODE 3` (whole media + reverse) plus a
mirrored `SOFFS`. The read side (`take_geometry`) already solves "axis = whole media, SOFFS = mirror
amount", so both directions line up; the real-host round trip (write -> read) was re-checked with
`MODE 3`.

## `SECTION_OVERLAP_SEC`

REAPER writes this line itself when it writes a SECTION; the default is decided by REAPER's item
properties, and writing it explicitly keeps the round trip independent of it.

## `DirectionEdit::reversed`

`length_sec` is the **forward window span** (written to the SECTION `LENGTH`; the host's own form is the
span and not the start), `s_offs` is the mirror start `D - forward window end`. `STARTPOS` is always 0:
under `MODE 3` the host does not use it to solve anything, and 0 matches the host's own output.

## `rewrite_take_direction`

Only three places are touched: the target take's `<SOURCE>` subtree, its `SOFFS`, and (when reversing)
the newly added SECTION header. Every other line is emitted **byte for byte**, the same rule as
`item_chunk::rewrite_item`: blocks that are not recognized are not parsed, reordered or formatted.

`take_guid` is only for **validation**: the chunk must really contain a take with that GUID. Otherwise
the chunk we got is not the one we think (the host swapped the item between two calls) and it is better
not to write.

Details inside the function:

- SOFFS keeps **its own** indentation: the section block's indentation belongs to the source block, and
  in a real chunk they may differ (the section may be indented extra). Rewriting it with the source's
  indentation would cause a pointless formatting drift.
- The section header: a REAPER SECTION is "a part of the source" and the inner block is still the
  original SOURCE.
- The inner block is **not indented**: the rule of a whole rewrite is "byte for byte except the target".
  Adding indentation would make a "reverse -> cancel reverse" round trip drift by two columns in the
  text, while REAPER is insensitive to indentation, so it costs diff noise and buys no readability.
- Cancel reverse lifts the SECTION's inner block out unchanged (if the source was not a SECTION, the
  text is the original itself: idempotent).
