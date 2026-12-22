# root_track_map.rs

Source: `backend/hifishifter-kernel/tests/root_track_map.rs`

Equivalence check of `TimelineState::root_track_map` against `resolve_root_track_id`.

## Why a dedicated comparison

`root_track_map` is put into the **per-clip** hot loops (`build_snapshot` /
`handle_update_timeline` / `schedule_stretch_jobs`), replacing repeated calls to
`resolve_root_track_id`. If the two diverge on some boundary, the symptom is a hard-to-attribute
error such as "the parameters of some child tracks suddenly do not take effect"; a case-by-case
comparison is the only reliable safety net.

The test lives in `tests/` and not in the `#[cfg(test)]` module of `model.rs`: both
`root_track_map` and `resolve_root_track_id` are public API and can be fully covered from outside
the crate, without touching that test module which already has tens of thousands of lines.
