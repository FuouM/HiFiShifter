//! Key vocabulary for relaying: the cross-platform identity of one key press.
//!
//! Design notes: docs/backend/hifishifter-plugin/editor/host_key_relay/strokes.md

use serde_json::Value;
use std::collections::HashSet;

/// Relayable keys as DOM `KeyboardEvent.code` values; a string table (not an enum) so there is
/// one place to edit. Whitelist and cross-language contract with the frontend `RELAYABLE_CODES`.
const CODES: &[&str] = &[
    "Space",
    "Enter",
    "Tab",
    "Escape",
    "Backspace",
    "Insert",
    "Delete",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "ArrowLeft",
    "ArrowUp",
    "ArrowRight",
    "ArrowDown",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
    "F13",
    "F14",
    "F15",
    "F16",
    "F17",
    "F18",
    "F19",
    "F20",
    "F21",
    "F22",
    "F23",
    "F24",
    "Numpad0",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadEnter",
    "NumpadAdd",
    "NumpadSubtract",
    "NumpadMultiply",
    "NumpadDivide",
    "NumpadDecimal",
];

/// One relayable key; the `&'static str` comes from the table, so the type guarantees the value
/// is in the table.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct KeyCode(&'static str);

impl KeyCode {
    /// DOM `code` to key; anything outside the table is `None` (no guessing).
    pub(crate) fn parse(code: &str) -> Option<Self> {
        CODES
            .iter()
            .find(|known| **known == code)
            .map(|known| KeyCode(known))
    }

    /// The original `code` (for logs and IPC).
    pub(crate) fn as_str(self) -> &'static str {
        self.0
    }
}

/// All values in the table; test builds only (production reads the table via `KeyCode::parse`).
#[cfg(test)]
pub(crate) fn relayable_codes() -> impl Iterator<Item = &'static str> {
    CODES.iter().copied()
}

/// One key press: a named key plus four modifier bits.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Stroke {
    pub(crate) code: KeyCode,
    pub(crate) ctrl: bool,
    pub(crate) shift: bool,
    pub(crate) alt: bool,
    pub(crate) meta: bool,
}

impl Stroke {
    /// A bare key (no modifier). Reposted window messages do not update the thread's async key
    /// state, so `Ctrl+Home` would read as `Home`; a Win32 limit, not laziness.
    #[cfg(windows)]
    pub(crate) fn is_bare(&self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.meta
    }

    /// Parses an IPC payload; missing modifier fields are `false`. Accepts flat and nested
    /// (`mods`) shapes so an outdated page never downgrades a chord to a bare key.
    pub(crate) fn from_json(value: &Value) -> Option<Self> {
        let code = KeyCode::parse(value.get("code")?.as_str()?)?;
        let nested = value.get("mods");
        let flag = |name: &str| {
            value
                .get(name)
                .or_else(|| nested.and_then(|mods| mods.get(name)))
                .and_then(Value::as_bool)
                .unwrap_or(false)
        };
        Some(Self {
            code,
            ctrl: flag("ctrl"),
            shift: flag("shift"),
            alt: flag("alt"),
            meta: flag("meta"),
        })
    }
}

/// The set of keys the plugin itself owns (product of `host_key_owned_set`). The native gate
/// rejects relaying an owned key, but only for entry B; see
/// [`OwnedStrokes::blocks_unbound_relay`].
#[derive(Default, Clone, Debug)]
pub(crate) struct OwnedStrokes(HashSet<Stroke>);

impl OwnedStrokes {
    /// Parses `[ { code, ctrl, shift, alt, meta } ]`; capped at 128 entries (the default table
    /// has 81 bindings).
    pub(crate) fn from_json(value: &Value) -> Self {
        let mut set = HashSet::new();
        for item in value.as_array().into_iter().flatten().take(128) {
            if let Some(stroke) = Stroke::from_json(item) {
                set.insert(stroke);
            }
        }
        Self(set)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the set is still empty (the frontend has not published yet); an empty set rejects
    /// everything (the conservative direction).
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn contains(&self, stroke: &Stroke) -> bool {
        self.0.contains(stroke)
    }

    /// Consistency gate: whether native code should block this relay. Blocks only entry B
    /// (`action` empty = unbound key); entry A is exempt because its keys are by definition in
    /// this set. See the design notes.
    pub(crate) fn blocks_unbound_relay(&self, action: &str, stroke: &Stroke) -> bool {
        action.is_empty() && (self.is_empty() || self.contains(stroke))
    }
}

#[cfg(test)]
mod tests;
