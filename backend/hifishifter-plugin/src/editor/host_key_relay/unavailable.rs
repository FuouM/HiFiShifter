//! Platforms without a way to hand a key back to the host.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/host_key_relay/unavailable.md

use super::{EscapeError, Fidelity, HostKeyEscape, Stroke, TargetKind};

/// Kept compiling on Windows (allow `dead_code`) so it does not rot before its platform.
#[allow(dead_code)]
pub(crate) struct UnavailableEscape;

impl HostKeyEscape for UnavailableEscape {
    fn fidelity(&self) -> Fidelity {
        Fidelity::Unavailable
    }

    fn escape(
        &mut self,
        _window: usize,
        _previous: Option<usize>,
        _stroke: &Stroke,
        _prefer_injected: bool,
    ) -> Result<(TargetKind, Fidelity), EscapeError> {
        // The state machine never gets here under `Fidelity::Unavailable`; an explicit failure
        // keeps a caller that forgot to check `Fidelity` from seeing a false success.
        Err(EscapeError::NoHostWindow)
    }

    fn focus_host(&mut self, _window: usize, _previous: Option<usize>) -> Result<(), EscapeError> {
        // Without a host window there is no focus to hand back.
        Err(EscapeError::NoHostWindow)
    }
}
