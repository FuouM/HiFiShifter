# nsf_hifigan_onnx/prewarm.rs

Source: `backend/hifishifter-kernel/src/nsf_hifigan_onnx/prewarm.rs`

Background prewarm, availability queries and ONNX diagnostic info.

## `model_files_present`

"Optimistic" should only cover "not tried yet", never "the file is simply not there". When the
package misses the weights (see `bundle.resources` in `tauri.conf.json` and
`scripts/checks/check-model-bundle.py`) session building necessarily fails, while `is_available()`
returns true until prewarm gives a verdict, so the UI keeps showing "editable" and the user draws
a whole pitch line only to get silence at render time, with a single `model not found` line in
the log.

Why hits are cached and misses are not: a hit is a final state (weights do not appear and
disappear within a process), so caching it makes the hot path one atomic read; a miss is probed
again each time, so a user who adds the model directory in settings recovers without a restart
(see the user-supplied directory of `model_store`).

## `ensure_background_prewarm`

The measured cost of a session build on a GPU device was about 4 s of blocked startup during
which the frontend could not interact; hence it must never happen on the UI thread / frontend init
command / engine worker / snapshot building.

## `is_available`

See `model_files_present`: that one failure cannot get better by trying again, and continuing to
report availability would only push the failure onto the user (silence after drawing).
