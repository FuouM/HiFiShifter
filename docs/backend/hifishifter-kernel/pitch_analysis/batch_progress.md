# batch_progress.rs

Source: `backend/hifishifter-kernel/src/pitch_analysis/batch_progress.rs`

Process-level progress of the current clip pitch analysis batch (total, completed, current clip
name), polled by the frontend through `get_pitch_analysis_progress`. The scheduler resets it
when a batch starts and when the last job finishes, and `clear_pitch_analysis_state` resets it
to zero. Counters are relaxed atomics; the current clip name sits behind a `Mutex`.
