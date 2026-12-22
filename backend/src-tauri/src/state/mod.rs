//! Timeline state: data model (re-exported from the kernel) and the runtime container.
//!
//! Design notes: docs/backend/src-tauri/state/mod.md

mod app;
mod commit;

pub use app::*;
pub use hifishifter_kernel::state::*;
