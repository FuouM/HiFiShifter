//! Process-level diagnostics: cheap observation code that must keep working when the
//! main thread is stuck, so it owns its threads and dump path.

pub mod main_thread_beat;
