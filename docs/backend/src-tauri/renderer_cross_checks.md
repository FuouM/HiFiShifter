# renderer_cross_checks.rs

Source: `backend/src-tauri/src/renderer_cross_checks.rs`

Consistency check between the render-side and mix-side curve samplers, across the app / kernel
boundary.

## Why this check lives in the app

It asserts that for the same curve and the same instant, the export-side sampler (the kernel's
`renderer::chain`) and the preview-side sampler (the app's `audio_engine::mix`) give the same
value. The two subjects sit on opposite sides of the boundary, so the criterion can only live
where both are visible: the app. A test on either side alone cannot find the defect shape
"each side is self-consistent but they differ from each other".

## `sample_curve_agrees_with_preview_mixer`

Preview and export must agree, including for out-of-range sections. This is the cross-module
criterion for the out-of-range semantics fix.

The two samplers take different input conventions:

- the render side takes **absolute seconds**;
- the mixer takes `abs_frame`, an **absolute sample index** (not a curve frame number), and
  converts it internally with `abs_frame / sample_rate` (see
  `volume_curve_samples_at_timeline_absolute_frame` in `mix.rs`).

So the test derives both inputs from one absolute-seconds value instead of passing the same
integer to both.
