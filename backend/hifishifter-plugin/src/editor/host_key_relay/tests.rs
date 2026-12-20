use super::*;

fn code(name: &str) -> KeyCode {
    KeyCode::parse(name).expect(name)
}

fn bare(name: &str) -> Stroke {
    Stroke {
        code: code(name),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }
}

fn playing(playing: bool) -> Option<Reading> {
    Some(Reading { playing })
}

/// 探针窗口 + 观察窗的推进器：把"20 ms 一次 tick"手写成显式时间，测试因此完全确定。
fn tick_for(
    arbiter: &mut Arbiter,
    from: Instant,
    millis: u64,
    reading: Option<Reading>,
) -> Vec<Effect> {
    let mut effects = Vec::new();
    let mut step = 20;
    while step <= millis {
        effects.extend(arbiter.tick(from + Duration::from_millis(step), reading));
        step += 20;
    }
    effects
}

fn escaped(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Escape { .. }))
        .count()
}

fn traces(effects: &[Effect]) -> Vec<&'static str> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::Trace(trace) => Some(*trace),
            _ => None,
        })
        .collect()
}

/// **不变量：宿主自己动了 ⇒ 按码闩锁，永不投递。**
///
/// 【为什么这是最重要的一条】有的宿主本来就会把按键交给插件视图处理。若我们也投一次，
/// 用户按一下 Space 会被处理两次（播放→又暂停），表现是"按了完全没反应" —— 比现状更坏。
#[test]
fn a_host_that_handles_the_key_itself_is_never_posted_to() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 0, "探针期间不得投递");

    // 宿主自己开始播放：探针看到翻转。
    let effects = tick_for(&mut arbiter, start, 100, playing(true));
    assert_eq!(escaped(&effects), 0, "宿主已处理 ⇒ 不得投递");
    assert_eq!(traces(&effects), vec!["host-native"]);

    // 同一个键之后都不再走这条路。
    let later = start + Duration::from_secs(1);
    let outcome = arbiter.on_key(later, "playback.toggle", bare("Space"), playing(true));
    assert_eq!(
        outcome.verdict,
        KeyVerdict::Rejected(RejectReason::HostNative)
    );
    assert!(outcome.effects.is_empty());
}

/// **不变量：闩锁按码记账 —— 宿主认识空格，不代表它认识 F2。**
///
/// 【为什么必须是按码】用一个键的观察结果锁死全部键，是把"这个宿主认识空格"
/// 误读成"这个宿主认识一切"。那样一来，只要宿主对某一个键有反应，其余所有键
/// （包括它根本不处理的 Home / F2）就永远不再让路。
#[test]
fn the_host_native_latch_is_per_key() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(true));
    assert_eq!(arbiter.host_native_count(), 1);

    // 另一个键照样让路。
    let later = start + Duration::from_secs(1);
    let outcome = arbiter.on_key(later, "playback.stop", bare("Enter"), playing(true));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    let effects = tick_for(&mut arbiter, later, 100, playing(true));
    assert_eq!(escaped(&effects), 1, "没被闩过的键必须照常让路");
}

/// **不变量：宿主没动 ⇒ 投递一次，并转入"以后立即投"。**
#[test]
fn a_host_that_ignores_the_key_gets_exactly_one_post() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));

    // 90 ms 探针内不得投递。
    let early = tick_for(&mut arbiter, start, 80, playing(false));
    assert_eq!(escaped(&early), 0, "探针未到期就投递 = 双触发的来源");

    let effects = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(escaped(&effects), 1, "探针到期后必须且只能投一次");

    // 第二下：模式已是 Relay ⇒ 立即投，不再等 90 ms。
    let second = start + Duration::from_millis(200);
    let outcome = arbiter.on_key(second, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "Relay 模式下必须立即投递");
}

/// **不变量：成功与超时都只留一行日志，绝不对用户说话。**
///
/// 【为什么超时也不说话】"让路没成"的下一步永远是同一个：点一下宿主窗口。而状态栏
/// 那个位置放不下一句完整的解释（状态片是 `shrink-0`，父容器 `truncate` 会把它
/// 从中间裁掉）。与其给一句被裁掉一半的警告，不如把事实留在日志与诊断包里。
#[test]
fn a_silent_success_and_a_silent_timeout() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(false));

    // 宿主动起来了：观察窗判成功。
    let success = tick_for(
        &mut arbiter,
        start + Duration::from_millis(100),
        60,
        playing(true),
    );
    assert_eq!(traces(&success), vec!["accepted"]);

    // 再来一次，这次宿主一直不动：观察窗到期后只记一行。
    let second = start + Duration::from_secs(1);
    arbiter.on_key(second, "playback.toggle", bare("Space"), playing(true));
    let timeout = tick_for(&mut arbiter, second, 460, playing(true));
    // 第一次超时：记账 + **升级**（下一次这个键改走注入）。两者都只进日志。
    assert_eq!(traces(&timeout), vec!["no-response", "escalate"]);
    assert_eq!(escaped(&timeout), 0, "观察窗只记账，不再投递");
    assert!(arbiter.prefers_injected(code("Space")));

    // 同一个动作再失败一次：照常记账，但不再重复升级。
    let third = start + Duration::from_secs(3);
    arbiter.on_key(third, "playback.toggle", bare("Space"), playing(true));
    let again = tick_for(&mut arbiter, third, 460, playing(true));
    assert_eq!(traces(&again), vec!["no-response"]);
}

/// **不变量：探针期间不接第二下；观察窗期间照接（连按 = 两次意图）。**
#[test]
fn a_second_key_during_the_probe_is_dropped_but_not_during_observation() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));

    let during_probe = arbiter.on_key(
        start + Duration::from_millis(40),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(
        during_probe.verdict,
        KeyVerdict::Rejected(RejectReason::InFlight)
    );
    assert!(during_probe.effects.is_empty());

    // 探针到期 ⇒ 投递一次，转入观察窗。
    let posted = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(escaped(&posted), 1);

    // 观察窗期间的第二次按键：照接、立即投递（连按两下 = 播 / 停）。
    let during_observe = arbiter.on_key(
        start + Duration::from_millis(200),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(during_observe.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&during_observe.effects), 1);
}

/// **不变量：连按与高频都被限流，且限流期间不提示。**
#[test]
fn bursts_are_rate_limited_without_nagging() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    tick_for(&mut arbiter, start, 100, playing(false));
    tick_for(&mut arbiter, start, 500, playing(false)); // 让观察窗走完

    // 距上次投递不到 60 ms：限流。
    let outcome = arbiter.on_key(
        start + Duration::from_millis(120),
        "playback.toggle",
        bare("Space"),
        playing(false),
    );
    assert_eq!(
        outcome.verdict,
        KeyVerdict::Rejected(RejectReason::RateLimited)
    );
    assert!(outcome.effects.is_empty(), "限流不该顺带提示用户");
}

/// **不变量：没有读数时跳过探针，直接让一次，并且绝不因此下结论。**
#[test]
fn a_missing_reading_skips_the_probe_and_stays_silent() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), None);
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "没有读数时直接让一次");

    let effects = tick_for(&mut arbiter, start, 460, None);
    assert_eq!(traces(&effects), Vec::<&str>::new(), "不可验证就无可奉告");
}

/// **不变量：读数迟到时观察窗就地升级为可验证，基线取第一次拿到的读数。**
#[test]
fn a_late_reading_upgrades_the_observation_window() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), None);
    // 100 ms 时读数出现（此时基线 = false）；之后宿主动了 ⇒ 成功。
    let effects = tick_for(&mut arbiter, start, 100, playing(false));
    assert_eq!(traces(&effects), Vec::<&str>::new());
    let effects = tick_for(
        &mut arbiter,
        start + Duration::from_millis(100),
        200,
        playing(true),
    );
    assert_eq!(traces(&effects), vec!["accepted"]);
}

/// **不变量：PassThrough 平台不付探针的成本。**
#[test]
fn pass_through_platforms_relay_immediately() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::PassThrough);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(escaped(&outcome.effects), 1, "PassThrough 必须立即让路");
}

/// **不变量：Unavailable 平台接手但什么都不做，只留一行日志。**
#[test]
fn unavailable_platforms_accept_without_posting_or_speaking() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Unavailable);
    let outcome = arbiter.on_key(start, "playback.toggle", bare("Space"), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 0, "本平台没有原语，不得假装投递");
    assert_eq!(traces(&outcome.effects), vec!["unavailable"]);

    let unbound = arbiter.on_unbound(start, bare("F2"));
    assert_eq!(unbound.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&unbound.effects), 0);
}

/// **不变量：带修饰的键照让，但只能走注入。**
///
/// 【为什么不再一律拒绝】合成消息确实不能忠实转交组合键（不更新异步键状态，
/// `Ctrl+Home` 会被读成 `Home`）。但**注入**可以 —— 于是"带修饰"从"拒绝的理由"
/// 变成"必须走注入的理由"，由原语按保真度裁决（见 `windows::escape`）。状态机
/// 只负责"该不该让"。
#[test]
fn a_modified_stroke_is_relayed_and_left_to_the_primitive() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let mut stroke = bare("Space");
    stroke.ctrl = true;
    // 入口 A：先探针（组合键同样可能被宿主自己处理），探针过后才投。
    let outcome = arbiter.on_key(start, "playback.toggle", stroke.clone(), playing(false));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    let relayed = tick_for(&mut arbiter, start, 120, playing(false));
    assert_eq!(escaped(&relayed), 1, "探针到期后必须真的投一次");

    // 入口 B：未绑定的组合键直接投（换一个更晚的时刻：让路的硬间隔是 60 ms）。
    let later = start + Duration::from_secs(1);
    let unbound = arbiter.on_unbound(later, stroke);
    assert_eq!(unbound.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&unbound.effects), 1);
}

/// **不变量：升级只作用于**那一个**失败过的键。**
///
/// 【为什么按码而不是全局】一次误判（宿主当时正忙 / 弹了模态框）不该让**所有**
/// 键都改走更贵的注入路径 —— 焦点租借是有代价的。按码记账，代价就只落在真正
/// 出问题的那个键上。
#[test]
fn escalation_is_scoped_to_the_key_that_failed() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(true));
    // 90 ms 探针：宿主没动 ⇒ 让一次（进入观察窗）。
    assert_eq!(
        traces(&tick_for(&mut arbiter, start, 120, playing(true))),
        vec!["relayed"]
    );
    // 400 ms 观察窗到期：宿主仍没动 ⇒ 记账 + 升级。
    let timeout = tick_for(
        &mut arbiter,
        start + Duration::from_millis(120),
        460,
        playing(true),
    );
    assert_eq!(traces(&timeout), vec!["no-response", "escalate"]);
    assert!(arbiter.prefers_injected(code("Space")));
    assert!(
        !arbiter.prefers_injected(code("F2")),
        "别的键不该为这一次失败买单"
    );
}

/// **不变量：升级不会在记完之后立刻消失。**
///
/// 【为什么只钉这一条】记账用的是真实时钟（`prefers_injected` 内部取
/// `Instant::now`），过期时间 120 s —— 测试里既不能等，也不该改系统时间。
/// 这里钉的是"刚记下就一定生效"，过期由 `ESCALATION_TTL` 的常量本身表达。
#[test]
fn an_escalation_survives_the_next_lookup() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    arbiter.on_key(start, "playback.toggle", bare("Space"), playing(true));
    tick_for(&mut arbiter, start, 120, playing(true));
    tick_for(
        &mut arbiter,
        start + Duration::from_millis(120),
        460,
        playing(true),
    );
    assert!(arbiter.prefers_injected(code("Space")));
    assert!(arbiter.prefers_injected(code("Space")));
}

/// **不变量：未绑定的键直接投，不付探针的 90 ms，也不进观察窗。**
#[test]
fn unbound_keys_are_posted_immediately_and_never_probed() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    let outcome = arbiter.on_unbound(start, bare("F2"));
    assert_eq!(outcome.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&outcome.effects), 1, "未绑定的键没有双触发风险");
    assert_eq!(traces(&outcome.effects), vec!["relayed-unbound"]);

    // 观察窗里没有任何待办：tick 不会产出成功/超时的结论。
    let after = tick_for(&mut arbiter, start, 460, playing(false));
    assert_eq!(traces(&after), Vec::<&str>::new());

    // 连按两下 = 两次意图，第二下不被"探针单飞"吃掉。
    let second = arbiter.on_unbound(start + Duration::from_millis(120), bare("F2"));
    assert_eq!(second.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&second.effects), 1);
}

/// **不变量：探针在飞时，未绑定键不投递、也不计入限流窗口。**
///
/// 【为什么钉死】入口 B 虽不探针，但它与入口 A 共享宿主反应：探针窗口内投出去
/// 的键会翻转 `playing`，`tick` 会把**探针那个键**误记成 host-native（闩的是
/// `pending.stroke.code`）—— 于是 Space 从此永远不再让路。这 90 ms 里让一让，
/// 比污染基线便宜得多。
#[test]
fn an_unbound_key_yields_while_a_probe_is_in_flight() {
    let start = Instant::now();
    let mut arbiter = Arbiter::new(Fidelity::Synthetic);
    // 入口 A 先启动一枚探针（Space，基线 playing=false）。
    let probe = arbiter.on_key(start, "transport.playPause", bare("Space"), playing(false));
    assert_eq!(probe.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&probe.effects), 0, "探针期间不投递");

    // 探针窗口内的未绑定键：拒为 InFlight，且不得记账 —— 否则下面限流会让它失败。
    let during = arbiter.on_unbound(start + Duration::from_millis(30), bare("F2"));
    assert_eq!(during.verdict, KeyVerdict::Rejected(RejectReason::InFlight));
    assert_eq!(escaped(&during.effects), 0);

    // 探针到期、宿主没动 ⇒ 转入 Relay 并投递 Space（观察窗同时启动）。
    let effects = tick_for(&mut arbiter, start, 120, playing(false));
    assert_eq!(escaped(&effects), 1, "探针到期应转投");

    // 观察窗在飞（非探针）不挡入口 B；等过 60 ms 限流间隔后 F2 立即可投 ——
    // 证明被拒的那次没有悄悄记进限流窗口。
    let after = arbiter.on_unbound(start + Duration::from_millis(200), bare("F2"));
    assert_eq!(after.verdict, KeyVerdict::Accepted);
    assert_eq!(escaped(&after.effects), 1);
}
