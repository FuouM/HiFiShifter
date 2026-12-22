//! Tombstone matching and creation for deleted base members.

use super::shared::{new_id, same_member};
use crate::param_blocks::types::{BlockGeometry, TakeSpan, UserParamBlock};

pub(super) fn tombstone_matches(tombstone: &UserParamBlock, member: &TakeSpan) -> bool {
    if !tombstone.deleted {
        return false;
    }
    let BlockGeometry::Take { members } = &tombstone.geometry else {
        return false;
    };
    members.len() == 1 && same_member(&members[0], member)
}

pub(super) fn make_tombstone(user: &UserParamBlock, member: &TakeSpan, seq: u64) -> UserParamBlock {
    UserParamBlock {
        id: new_id(
            "tomb",
            &format!(
                "{}:{}:{}:{}:{:.9}:{:.9}",
                user.id,
                member.clip_id,
                member.take_id,
                member.cycle,
                member.source_start_sec,
                member.source_end_sec
            ),
        ),
        geometry: BlockGeometry::Take {
            members: vec![member.clone()],
        },
        deleted: true,
        manual: false,
        value: None,
        transition_out_sec: None,
        created_seq: seq,
        base_cover: user.base_cover.clone(),
    }
}
