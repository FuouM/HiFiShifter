# status.rs

Source: `backend/hifishifter-capture/src/status.rs`

Wire shape of `capture_status`, shared by the VST3 and CLAP shells.

## Why this JSON lives in the runtime

The frontend Capture panel understands exactly one shape. A missing field removes a sentence
the UI should say; a field whose meaning drifts turns into "the button says it can record,
but nothing is recorded". If VST3 and CLAP each wrote their own copy they would drift, so the
runtime supplies the shape and the format shell adds only the three readings that **only it
knows** (see `StatusExtras`).

## `StatusExtras::ui_playhead_offset`

It is a host property observed during audio (VEGAS's render cache); the capture store does not
know the host cursor. Capture spans are recorded in the feed domain (tape bookkeeping
requires that), but the display layer (timeline red band, parameter editor ruler) must be in
the same domain as the playhead, so the shell supplies the correction.

## `capture_json`

`runs` and the current position describe how much of the feed domain has been recorded.
VEGAS's render cache makes the feed position lead its own UI cursor by a warm-up window. The
playhead already subtracts that difference (see `StreamBlock::playhead_offset`); if the
capture band did not, it would be shifted right as a whole: the cursor shows 0:19 while the
red band starts at 0:19 + lead. Only display values are shifted; the project positions of
tape and material stay unchanged.

A run list is published rather than only the union. The union would draw "jump to 30 s and
keep recording" as one continuous 0..33 s band, although nothing was recorded in the 30 s in
between.

## `status_json` readings

- **Recording progress:** during recording something in the UI must move. Without it the
  user sees a "0.0 s recorded" number while the timeline does not change, which is where
  "I do not know what I recorded" comes from. The frontend draws the band; this supplies the
  geometry.
- **Captured but no content:** a fully silent recording produces no clips, so the timeline
  is blank while the panel says "recorded". Publishing captured frames together with the
  clip count lets the UI say "12.5 s captured, but the input bus is silent" instead of
  showing three contradicting readings.
- **Missing captures (in manifest, not local):** sidecars do not follow a project copied to
  another machine. The UI must be able to say which takes are lost and how long they are,
  not just leave a log line.
- **Standby as its own reading:** after arming and before the host plays, the material is
  necessarily still zero. That is a different wait than "recording": the first waits for the
  user to press play, the second accumulates material.
- **`sawContext` / `sawInput` / `sawOffline` are "observed", not "declared":** they describe
  what the host actually does, and hosts do not declare it. The frontend picks the guidance
  text from them.
- **`canCapture`:** the only hard precondition for recording is a project position (audio
  is aligned by project frame; without it the whole path does not hold). `host_ready` is
  also considered: a host that declared the project rate is running this instance. While
  stopped, some hosts send no audio block at all (REAPER's CLAP path), so judging only by
  "position seen" would leave the record button grey until the user did something.
- **`limitWarning`:** reaching the duration limit stops recording by itself, and that limit
  is a value the user set, so warn ahead.
- **`output`:** processed result, raw recording and host audio all sound plausible, and the
  difference between them is exactly "did my edit take effect"; the user cannot judge that
  alone.

## Tests

The capture band is display-only: the host-cursor shift must keep the length. A 2026-11-22
field observation had the red band and parameter editor ruler 0.3 s to the right when only
the playhead was aligned.
