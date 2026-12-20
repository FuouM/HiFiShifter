use super::host_value_compatible;
use super::{RenderFacts, RenderItemFacts};

/// **不变量：两个写者不得互相把对方的字段刷成默认值。**
///
/// 【为什么钉这条】`render_facts` 有两个写者：原生扩展的实例给出方向 / 循环源 /
/// 声道模式，没有原生适配器的实例只能给出 ARA 那三项（时间拉伸 / 头尾淡化）。
/// 旧实现是**整表替换**，于是两者交替把对方的真值刷成默认值 ⇒ 每一轮都
/// `facts_changed == true` ⇒ 推进 `render_epoch` ⇒ 扇出全部实例重渲。现场就是
/// 这样把一份没有人操作的空闲工程烧成 4–30 Hz 的持续重算。
///
/// 判据三条：原生字段在 ARA 写入之后仍在；ARA 字段真的更新了；**第二轮**同样的
/// 写入不再算作变化（收敛，而不是每轮都报「变了」）。
#[test]
fn the_two_fact_writers_cannot_flip_each_others_fields() {
    let mut facts = RenderFacts::default();
    // 原生写者：循环源开、声道模式 2。
    assert!(facts.merge_native_fields([("item-A".to_string(), false, true, 2)], None));
    // ARA 写者：同一条 item 上开时间拉伸。
    assert!(facts.merge_ara_fields([("item-A".to_string(), true, false, false)], None));
    let entry = *facts.items.get("item-A").expect("同一个身份只能有一条");
    assert!(
        entry.loop_enabled && entry.channel_mode == 2,
        "ARA 写者不得把原生字段刷成默认值，得到 {entry:?}"
    );
    assert!(entry.timestretch, "ARA 自己的字段必须照实更新");
    assert_eq!(facts.items.len(), 1, "不许出现并行的第二份身份");
    // 收敛：同样的两轮写入再来一次，都不该再报「变了」。
    assert!(!facts.merge_native_fields([("item-A".to_string(), false, true, 2)], None));
    assert!(!facts.merge_ara_fields([("item-A".to_string(), true, false, false)], None));
}

/// **不变量：显式删除集只收敛到本写者拥有的键空间。**
#[test]
fn an_owned_key_set_removes_only_the_identities_it_covers() {
    let mut facts = RenderFacts::default();
    facts.merge_native_fields(
        [
            ("item-A".to_string(), false, false, 0),
            ("item-B".to_string(), false, false, 0),
        ],
        None,
    );
    let owned: std::collections::BTreeSet<String> = ["item-A".to_string()].into();
    assert!(
        facts.merge_native_fields([("item-A".to_string(), false, false, 0)], Some(&owned)),
        "item-B 消失必须算作变化"
    );
    assert_eq!(facts.items.len(), 1);
    assert!(facts.items.contains_key("item-A"));
}
/// 两个来源的字段都必须参与相等判定 —— 否则"宿主改了内容淡化/时间拉伸"不会推进
/// `render_epoch`，波形更新而声音不变（`RenderFacts` 存在的唯一理由）。
#[test]
fn both_native_and_ara_facts_participate_in_the_equality() {
    let base = RenderItemFacts {
        reversed: false,
        loop_enabled: false,
        channel_mode: 0,
        timestretch: false,
        content_fade_head: false,
        content_fade_tail: false,
    };
    let with = |f: fn(&mut RenderItemFacts)| {
        let mut v = base;
        f(&mut v);
        RenderFacts::from_items([("item-1".to_string(), v)])
    };
    let reference = RenderFacts::from_items([("item-1".to_string(), base)]);
    for mutate in [
        (|f: &mut RenderItemFacts| f.reversed = true) as fn(&mut RenderItemFacts),
        |f: &mut RenderItemFacts| f.loop_enabled = true,
        |f: &mut RenderItemFacts| f.channel_mode = 4,
        |f: &mut RenderItemFacts| f.timestretch = true,
        |f: &mut RenderItemFacts| f.content_fade_head = true,
        |f: &mut RenderItemFacts| f.content_fade_tail = true,
    ] {
        assert_ne!(
            with(mutate),
            reference,
            "每一项渲染事实变化都必须改变指纹，否则不会触发重渲染"
        );
    }
}

#[test]
fn identical_values_are_compatible() {
    assert!(host_value_compatible(0.0, 0.0));
    assert!(host_value_compatible(4.0, 4.0));
    assert!(host_value_compatible(-1.25, -1.25));
}

#[test]
fn f32_round_trip_of_playback_rate_stays_compatible() {
    // `Clip::playback_rate` 是 f32，写回前置检查拿它与 REAPER 的 f64 `D_PLAYRATE`
    // 比 —— f32 往返本身就有 ~1e-7 相对误差。这一档**必须**判为相容，否则用户
    // 每改一次速率都会撞 "host clip changed before GUI commit"。
    for rate in [0.25_f32, 0.5, 1.0, 1.5, 2.0, 4.0] {
        let projected = rate as f64;
        let host = (rate as f64) * (1.0 + 1e-7);
        assert!(
            host_value_compatible(projected, host),
            "f32 round-trip of {rate} must stay compatible"
        );
    }
}

#[test]
fn a_real_geometry_change_is_rejected() {
    // 1e-4 秒在 44.1k 上约 4 个采样点，是真实的移动，不是舍入。
    assert!(!host_value_compatible(0.0, 1e-4));
    assert!(!host_value_compatible(1.0, 1.001));
    assert!(!host_value_compatible(48000.0, 48000.5));
}

#[test]
fn absolute_floor_covers_values_near_zero() {
    // 接近 0 的量没有相对项可用，由 1e-6 的绝对项兜底。
    assert!(host_value_compatible(0.0, 5e-7));
    assert!(!host_value_compatible(0.0, 2e-6));
}

#[test]
fn non_finite_values_are_never_compatible() {
    assert!(!host_value_compatible(f64::NAN, f64::NAN));
    assert!(!host_value_compatible(f64::INFINITY, f64::INFINITY));
    assert!(!host_value_compatible(0.0, f64::NAN));
    assert!(!host_value_compatible(f64::INFINITY, 1.0));
}
