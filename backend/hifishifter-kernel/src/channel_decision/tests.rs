use super::*;

const SIG: u64 = 42;
const FP: u64 = 0xDEAD_BEEF;
const REGION: Option<(i64, i64)> = Some((0, 10_000));

#[test]
fn missing_record_needs_scan() {
    assert!(needs_auto_scan(None, Some(FP), SIG, REGION));
}

#[test]
fn settled_auto_record_needs_no_scan() {
    let record = ChannelDecisionRecord::auto(VERDICT_TRUE_STEREO, Some(FP), SIG, REGION);
    assert!(!needs_auto_scan(Some(record), Some(FP), SIG, REGION));
}

#[test]
fn every_context_change_invalidates_the_record() {
    let record = ChannelDecisionRecord::auto(VERDICT_FAKE_STEREO, Some(FP), SIG, REGION);
    // 源文件被替换
    assert!(needs_auto_scan(Some(record), Some(FP + 1), SIG, REGION));
    // 抽样策略变化
    assert!(needs_auto_scan(Some(record), Some(FP), SIG + 1, REGION));
    // 消费区间变化（trim / 拆分）
    assert!(needs_auto_scan(
        Some(record),
        Some(FP),
        SIG,
        Some((0, 9_000))
    ));
}

#[test]
fn pending_record_is_always_retried() {
    let record = ChannelDecisionRecord::pending(None, SIG, REGION);
    assert!(record.is_pending());
    assert!(needs_auto_scan(Some(record), None, SIG, REGION));
    // 上下文一字未变也照样重试 —— 这正是「读不到」与「已定论」的区别。
    assert!(needs_auto_scan(Some(record), Some(FP), SIG, REGION));
}

#[test]
fn user_record_is_never_scanned() {
    let record = ChannelDecisionRecord::user(2);
    assert!(record.is_user());
    assert!(record.is_trusted_user_seal());
    assert_eq!(record.chosen_mode, Some(2));
    assert!(!record.is_authoritative_for(None, SIG, REGION));
    assert!(!needs_auto_scan(Some(record), Some(FP), SIG, REGION));
    // 连上下文变化也不该把它拉回候选：用户的选择是终局的。
    assert!(!needs_auto_scan(Some(record), Some(FP + 1), SIG + 1, None));
}

#[test]
fn a_user_seal_without_a_recorded_choice_is_not_a_seal() {
    // 回归：加载边界曾把"没有档案"批量伪造成用户封印（标着用户决定、却没记
    // 用户选了什么）。本程序写出的每个工程都是 v5，于是那个伪造让折叠功能
    // 对所有保存过的工程永久失效 —— 右键"扫描假立体声并转换"什么都不做。
    let fabricated = ChannelDecisionRecord {
        origin: ORIGIN_USER,
        verdict: VERDICT_USER,
        chosen_mode: None,
        fingerprint: None,
        policy_sig: 0,
        region_q: None,
    };
    assert!(fabricated.is_user(), "origin 上它仍标着用户");
    assert!(fabricated.is_untrusted_user_seal());
    assert!(!fabricated.is_trusted_user_seal());
    assert!(
        needs_auto_scan(Some(fabricated), Some(FP), SIG, REGION),
        "没有记录'选了什么'的封印不能让 Take 免疫于折叠"
    );
}

#[test]
fn user_seal_round_trips_with_the_chosen_mode() {
    let record = ChannelDecisionRecord::user(3);
    let json = serde_json::to_string(&record).expect("serialize");
    let back: ChannelDecisionRecord = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(back, record);
    assert_eq!(back.chosen_mode, Some(3));

    // 越界模式在构造时被规范化，绝不会把非法值写进档案。
    assert_eq!(ChannelDecisionRecord::user(99).chosen_mode, Some(0));
}

#[test]
fn record_without_fingerprint_is_never_authoritative() {
    let record = ChannelDecisionRecord::auto(VERDICT_MONO, None, SIG, REGION);
    assert!(!record.is_authoritative_for(None, SIG, REGION));
    assert!(needs_auto_scan(Some(record), None, SIG, REGION));
}

#[test]
fn record_round_trips_through_serde() {
    let record = ChannelDecisionRecord::auto(VERDICT_FAKE_STEREO, Some(FP), SIG, REGION);
    let json = serde_json::to_string(&record).expect("serialize");
    let back: ChannelDecisionRecord = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(record, back);

    // 缺字段的旧档案必须能读出来（前向兼容：手改 / 未来加字段）。
    let sparse: ChannelDecisionRecord =
        serde_json::from_str(r#"{"origin":1,"verdict":4}"#).expect("sparse");
    assert_eq!(sparse.origin, ORIGIN_USER);
    assert_eq!(sparse.verdict, VERDICT_USER);
    assert_eq!(sparse.fingerprint, None);
}
