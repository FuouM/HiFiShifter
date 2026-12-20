use super::{dyn_needs_level_analysis, dyn_panel_open_roots};
use crate::sync::MutexExt;

/// DYN level analysis must not depend on `compose_enabled` (dynamics is a mix-level parameter).
#[test]
fn dyn_level_analysis_is_independent_of_compose_enabled() {
    use crate::renderer::common_params::DYN_PARAM_ID;

    let mut tl = crate::state::TimelineState::default();
    let root_id = tl.add_track(Some("root".to_string()), None, None);
    // Synthesis explicitly off: this is the whole point of the test.
    if let Some(t) = tl.tracks.iter_mut().find(|t| t.id == root_id) {
        t.compose_enabled = false;
    }

    let mut entry = crate::state::TrackParamsState::default();

    // 1) No dyn line drawn, panel not open: no analysis needed.
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "无曲线且面板未打开时不应触发分析"
    );

    // 2) The user drew real targets: analysis needed (even with compose off).
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![1.0f32, 0.5, 2.0]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "compose 关闭但用户画了 dyn 时仍必须分析"
    );

    // 3) Only sentinel frames (-1 = follow the original), panel closed: no analysis.
    let sentinel_only = crate::renderer::common_params::DYN_FOLLOW_ORIG;
    entry
        .extra_curves
        .insert(DYN_PARAM_ID.to_string(), vec![sentinel_only; 8]);
    tl.params_by_root_track
        .insert("root".to_string(), entry.clone());
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "只有哨兵帧且面板未打开时不必分析"
    );

    // 4) Panel open (registered by the frontend): analysis needed even with no point drawn.
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.insert("root".to_string());
    }
    assert!(
        dyn_needs_level_analysis(&tl, "root"),
        "面板已打开时必须分析，否则基线/波形永远是空的"
    );
    // Clean up, to avoid polluting other tests in the same process.
    {
        let mut roots = dyn_panel_open_roots().lock_or_recover();
        roots.remove("root");
    }
    assert!(
        !dyn_needs_level_analysis(&tl, "root"),
        "面板关闭后应停止分析"
    );
}
