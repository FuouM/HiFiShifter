use super::*;

fn ticket(edit: u64, model: u64, epoch: u64) -> RenderTicket {
    RenderTicket {
        edit,
        model,
        epoch,
        input: 7,
    }
}

/// **回归：临时收回 PCM 不是“模型没收口”。**
///
/// 【为什么这条是用户报障的原形】宿主在一次渲染作业中途临时收回 PCM 授权 1.4 秒
/// （现场 E6）。旧实现在 `revoke_snapshots` 里把 `ready` 按回 `false`，于是作业
/// **出口**读到“未就绪”，把一份已经算完的成品报成 `Conflict: host model changed`
/// （code 17）：快照不发布，波形与声音一起消失；重试 8 次后编辑侧退避到 5 秒。
///
/// 正确的分工：收回输入只推进 `render_epoch`（成品作废，重排一次），
/// `model_settled` 只由“模型收口”改变。
#[test]
fn revoking_pcm_keeps_the_model_settled_flag() {
    let document = DocumentSession::new(50_201);
    document.model_settled.store(true, Ordering::Release);
    let epoch = document.render_epoch.load(Ordering::Acquire);
    document.revoke_renderers();
    assert!(
        document.model_settled.load(Ordering::Acquire),
        "收回 PCM 是输入问题，不是模型问题：模型仍然是收口的"
    );
    assert!(
        document.render_epoch.load(Ordering::Acquire) > epoch,
        "但成品必须作废：代次前进，出口的票据比较因此自然拒绝它"
    );
    document.close();
}

/// **不变量：53 个实例各报一次几何变化 ⇒ 文档级代次只前进一次。**
///
/// 【为什么钉死】REAPER 每个 playback region 一个实例，结构编辑时它们同时看到
/// 「本实例的几何缓存变了」。旧实现每实例各推一次文档级代次，编辑器就被叫醒
/// 53 次、整份重装时间线 —— 现场 6 分钟 2031 次 projection epoch、306 KB/s 下行。
#[test]
fn the_document_geometry_revision_moves_once_per_model_generation() {
    let document = DocumentSession::new(50_301);
    let before = document.ui_geometry_revision.load(Ordering::Acquire);
    for _ in 0..53 {
        document.note_document_geometry_changed(7);
    }
    assert_eq!(
        document.ui_geometry_revision.load(Ordering::Acquire),
        before + 1,
        "同一代模型只该推进一次"
    );
    document.note_document_geometry_changed(8);
    assert_eq!(
        document.ui_geometry_revision.load(Ordering::Acquire),
        before + 2,
        "新一代模型必须再推进一次"
    );
    document.close();
}
/// **回归：模型前进而渲染输入没变 ⇒ 静默重排，绝不报 code 17。**
///
/// 【现场原形】Conflict: host model changed during automatic apply: model was
/// 12→13, edit 107→107, epoch 42→43 —— edit 没动、输入没动，只是一次宿主
/// 结构抖动。把它报成冲突会让状态栏反复报错，并把一次只需重排的作业变成一次
/// 用户可见的失败。
#[test]
fn a_model_bump_without_an_input_change_is_only_superseded() {
    let before = ticket(107, 12, 42);
    let after = RenderTicket {
        model: 13,
        epoch: 43,
        ..before
    };
    assert_eq!(
        exit_verdict(true, true, before, after),
        ExitVerdict::Superseded,
        "输入没变 ⇒ 只是这一版作废，重排一次就好"
    );
    let changed_input = RenderTicket {
        input: before.input.wrapping_add(1),
        ..after
    };
    assert_eq!(
        exit_verdict(true, true, before, changed_input),
        ExitVerdict::ModelConflict,
        "输入真的变了 ⇒ 必须报给用户"
    );
}
/// **回归：出口只认票据。**
///
/// 【为什么必须钉住】出口判据一旦重新去问 `model_settled`，一次与本次作业无关的
/// 临时输入事件就会把成品判成冲突 —— 这正是 `revoking_pcm_keeps_the_model_settled_flag`
/// 那条的另一半：光让那个布尔保持真不够，出口还必须**根本不看它**。
#[test]
fn the_exit_check_only_looks_at_the_ticket() {
    let before = ticket(107, 4, 166);
    assert_eq!(exit_verdict(true, true, before, before), ExitVerdict::Keep);
    // 一次编辑 ⇒ 这一版作废，重排一次就好。
    assert_eq!(
        exit_verdict(true, true, before, ticket(109, 4, 166)),
        ExitVerdict::Superseded,
        "edit 变了只是作废，不是冲突"
    );
    // 一次输入收回 ⇒ 同上（`revoke_snapshots` 只推进 epoch）。
    assert_eq!(
        exit_verdict(true, true, before, ticket(107, 4, 312)),
        ExitVerdict::Superseded,
        "epoch 变了只是作废，不是冲突"
    );
    // 宿主在作业期间真的换了模型**且**渲染输入跟着变了 ⇒ 这才是 code 17。
    assert_eq!(
        exit_verdict(
            true,
            true,
            before,
            RenderTicket {
                input: 8,
                ..ticket(107, 5, 166)
            }
        ),
        ExitVerdict::ModelConflict,
        "模型与输入都变了才报冲突"
    );
    // 文档关了 / 调用方取消 ⇒ 静默。
    assert_eq!(
        exit_verdict(false, true, before, before),
        ExitVerdict::Superseded
    );
    assert_eq!(
        exit_verdict(true, false, before, before),
        ExitVerdict::Superseded
    );
}
