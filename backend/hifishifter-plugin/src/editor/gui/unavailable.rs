//! The single implementation of the "no GUI" path.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/gui/unavailable.md

#![cfg_attr(windows, allow(dead_code))]

use super::port::{EditorHost, GuiFidelity};

/// Handle stating that this platform has no embedded editor.
pub(crate) struct UnavailableHost {
    reason: &'static str,
}

impl UnavailableHost {
    pub(crate) fn new(reason: &'static str) -> Self {
        Self { reason }
    }
}

impl EditorHost for UnavailableHost {
    fn fidelity(&self) -> GuiFidelity {
        GuiFidelity::Unavailable(self.reason)
    }

    fn resize(&self, _width: i32, _height: i32) -> Result<(), String> {
        Ok(())
    }

    fn focus(&self) -> Result<(), String> {
        Err(self.reason.to_owned())
    }

    fn forward_edit_key(&self, _key: char, _mods: i16, _down: bool) -> bool {
        false
    }

    fn host_tick(&self) {}

    fn close(&self) {}
}

/// Fallback reason (targets that are neither Windows nor unix).
#[cfg_attr(any(windows, unix), allow(dead_code))]
pub(crate) fn reason() -> &'static str {
    "the embedded editor is not implemented for this target"
}
