//! Source-domain edit primitives of parameter blocks.
//!
//! Every edit only rewrites `ParamBlockEditSet`, never absolute frames; `compose` consumes the
//! result; App/plugin change blocks only through this module. New blocks must go through
//! `place_user_block`, which trims the old user blocks they cover.

mod create;
mod delete;
mod game_restore;
mod group;
mod place;
mod projection_helpers;
mod resize;
mod shared;
mod split;
mod tombstone;

pub use create::{create_block, create_block_with_id, set_transition};
pub use delete::{delete_blocks, restore_deleted_blocks, DeletedParamBlockSnapshot};
pub use game_restore::{restore_game_block_ranges, restore_game_blocks};
pub use group::{group_blocks, ungroup_user_block};
pub use place::{ensure_editable_user_block, place_user_block};
pub use resize::resize_block;
pub use split::split_block;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_merge_tests;
