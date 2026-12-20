use super::*;
use std::time::{Duration, Instant};

fn version(edit: u64) -> PreparedVersion {
    PreparedVersion {
        model: 1,
        edit,
        epoch: 1,
        assignment: 1,
        keys: vec![7],
    }
}

/// **I8：同一版本在窗口内反复渲染 ⇒ 必须停下来。**
///
/// 【为什么这是回归】现场那条闭环里每一轮渲染的输入都"确实变了"（曲线长度/内容
/// 在抖），所以任何基于"输入没变"的闸都不会响。能识别它的只有"同样的版本号反复
/// 出现"：版本号是五个计数器的元组，只有真的变了才会变。
#[test]
fn the_repeat_gate_stops_a_self_exciting_render_loop() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    // 前 LIMIT 次放行。
    for step in 0..REPEAT_RENDER_LIMIT {
        assert!(matches!(
            gate.observe(&version(9), now + Duration::from_millis(step as u64 * 10)),
            RepeatVerdict::Proceed
        ));
    }
    // 第 LIMIT + 1 次开始压住。
    let verdict = gate.observe(
        &version(9),
        now + Duration::from_millis(REPEAT_RENDER_LIMIT as u64 * 10),
    );
    match verdict {
        RepeatVerdict::Suppress { count, .. } => {
            assert_eq!(count, REPEAT_RENDER_LIMIT + 1);
        }
        RepeatVerdict::Proceed => panic!("同一版本第 {} 次必须被压住", REPEAT_RENDER_LIMIT + 1),
    }
}

/// **真实编辑永远过闸**：版本号每次都不一样（拖滑块的每一帧都是新版本）。
#[test]
fn a_real_edit_always_gets_through_the_repeat_gate() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    for step in 0..500u64 {
        assert!(
            matches!(
                gate.observe(&version(step), now + Duration::from_millis(step)),
                RepeatVerdict::Proceed
            ),
            "版本一直在变 ⇒ 每次都放行（第 {step} 帧）"
        );
    }
}

/// 窗口过期后同一版本重新计次：那是"隔了很久又渲染了同一版本"（用户重新播放 /
/// 宿主重新取音频），属于正常重放，不是自激。
#[test]
fn a_replay_after_the_window_is_not_treated_as_self_excitation() {
    let mut gate = RepeatRenderGate::default();
    let now = Instant::now();
    for step in 0..=REPEAT_RENDER_LIMIT {
        gate.observe(&version(3), now + Duration::from_millis(step as u64));
    }
    let later = now + REPEAT_RENDER_WINDOW + Duration::from_millis(1);
    assert!(matches!(
        gate.observe(&version(3), later),
        RepeatVerdict::Proceed
    ));
}

/// **版本分量：先变的那个就是"为什么又渲染了"的答案。**
///
/// 【为什么要钉顺序】五个分量各自对应一种成因（宿主改内容 / 用户改曲线 / 宿主改渲染
/// 事实 / 分配抖动 / region 集合变化）。日志里那一个词必须稳定，否则"上一次是 epoch、
/// 这一次是 keys"会被读成两种完全不同的故障。
#[test]
fn the_deciding_component_names_the_first_difference() {
    let base = version(5);
    assert_eq!(
        PreparedVersion::deciding_component(&base, &base),
        "unchanged"
    );

    let mut edit = version(5);
    edit.edit = 6;
    assert_eq!(PreparedVersion::deciding_component(&base, &edit), "edit");

    let mut model = version(5);
    model.model = 2;
    model.edit = 6;
    assert_eq!(
        PreparedVersion::deciding_component(&base, &model),
        "model",
        "多个分量同时变时，报最先判定的那一个"
    );

    let mut epoch = version(5);
    epoch.epoch = 9;
    assert_eq!(PreparedVersion::deciding_component(&base, &epoch), "epoch");

    let mut assignment = version(5);
    assignment.assignment = 9;
    assert_eq!(
        PreparedVersion::deciding_component(&base, &assignment),
        "assignment"
    );

    let mut keys = version(5);
    keys.keys = vec![8];
    assert_eq!(PreparedVersion::deciding_component(&base, &keys), "keys");
}
