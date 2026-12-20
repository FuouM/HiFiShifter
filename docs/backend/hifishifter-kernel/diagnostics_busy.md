# diagnostics_busy.rs

Source: `backend/hifishifter-kernel/src/diagnostics_busy.rs`

Process-wide "diagnostics running" flag: **while it is set, the audio path must be silent**.

## What it solves

The inference-device benchmark and the startup warm-up both build ONNX sessions in the
background and run several rounds of real inference. They compete with the real-time audio
thread for the same cores, and the ORT CPU EP spin-waits by default, so the user hears
dropouts, pops and noise. Tuning the thread count afterwards can only **lower** the
probability and gives no guarantee of "no noise".

So the criterion is different here: during diagnostics the output is **muted outright**, and
the question "will there be noise" does not exist structurally.

## Why mute instead of stopping the clock

Only zeros are written and the position advances as usual. Stopping the clock freezes the
playhead and the user thinks the program hung; "playhead moving, no sound" is a shape every
DAW user has seen and understands at once (export and offline rendering look like that).

## Why a count and not a boolean

Warm-up and benchmark can overlap (the user clicks "run benchmark" before warm-up ends). A
boolean would be overwritten by the latter and cleared early by whichever ends first, so
muting would be lifted midway while another diagnostic is still running. A count plus an RAII
guard makes "the last one to leave turns off the light".

## Why it lives in the kernel

Writers are in the kernel (benchmark, warm-up); readers are the audio callback in src-tauri
(`audio_engine/mix.rs`, output muting) and the real-time output stage of hifishifter-plugin
(`capture_stage` in `render/extension/playback.rs`, which only suppresses the real-time
stream and leaves offline rendering alone). Both depend on the kernel, so living here avoids
a reverse dependency.

## `LABELS`

Why labels besides the count: "the audio was muted" and "**which** warm-up muted it" are two
different things. The first line of the main-thread hang dump must answer the latter,
otherwise the user only sees "no sound at startup" and we can only guess which of the three
models it was.

## `SERIAL` (tests)

Why serial execution must be explicit: each case asserts the depth "from my enter to my
leave", while cargo runs cases of one test binary concurrently, so A would see B's guard. The
symptom was "green alone, occasionally red in the full run", a red that points at no product
defect and makes every full regression need a human decision on "is this the known flake
again".
