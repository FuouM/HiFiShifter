//! `TimelineState` clip command layer: add, move, delete, state patching, bulk create/copy,
//! split (with transitions), glue, grouping, silence cut, import/replace, pitch-reference
//! conversion. One `impl TimelineState` block per submodule.
//!
//! Design notes: docs/backend/hifishifter-kernel/state/clips.md

mod add;
mod bulk;
mod glue;
mod group;
mod move_ops;
mod patch;
mod pitch_reference;
mod silence;
mod split;

#[cfg(test)]
mod glue_tests;
#[cfg(test)]
mod slip_guard_tests;
