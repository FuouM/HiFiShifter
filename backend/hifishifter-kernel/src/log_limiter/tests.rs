use super::*;

#[test]
fn limited_decision_first_call_emits() {
    let mut state = RateLimitState {
        last_emit: None,
        suppressed: 0,
    };
    let now = Instant::now();
    match limited_decision(&mut state, now, RATE_LIMIT_WINDOW) {
        EmitDecision::Emit {
            previously_suppressed,
        } => {
            assert_eq!(previously_suppressed, 0);
        }
        EmitDecision::Suppress => panic!("first call must emit"),
    }
}

#[test]
fn limited_decision_suppresses_within_window() {
    let mut state = RateLimitState {
        last_emit: None,
        suppressed: 0,
    };
    let now = Instant::now();
    assert!(matches!(
        limited_decision(&mut state, now, RATE_LIMIT_WINDOW),
        EmitDecision::Emit { .. }
    ));
    for i in 1..=5u64 {
        let at = now + Duration::from_millis(100 * i);
        assert!(matches!(
            limited_decision(&mut state, at, RATE_LIMIT_WINDOW),
            EmitDecision::Suppress
        ));
    }
    assert_eq!(state.suppressed, 5);
}

#[test]
fn limited_decision_flushes_suppressed_count_after_window() {
    let mut state = RateLimitState {
        last_emit: None,
        suppressed: 0,
    };
    let now = Instant::now();
    assert!(matches!(
        limited_decision(&mut state, now, RATE_LIMIT_WINDOW),
        EmitDecision::Emit { .. }
    ));
    for i in 1..=3u64 {
        let at = now + Duration::from_millis(100 * i);
        assert!(matches!(
            limited_decision(&mut state, at, RATE_LIMIT_WINDOW),
            EmitDecision::Suppress
        ));
    }
    // 窗口过期后的下一条：放行，并携带上一窗口累计的抑制条数。
    let after_window = now + RATE_LIMIT_WINDOW + Duration::from_secs(1);
    match limited_decision(&mut state, after_window, RATE_LIMIT_WINDOW) {
        EmitDecision::Emit {
            previously_suppressed,
        } => {
            assert_eq!(previously_suppressed, 3);
        }
        EmitDecision::Suppress => panic!("call after window must emit"),
    }
    assert_eq!(state.suppressed, 0);
}

#[test]
fn limited_decision_re_arms_window_after_flush() {
    let mut state = RateLimitState {
        last_emit: None,
        suppressed: 0,
    };
    let now = Instant::now();
    assert!(matches!(
        limited_decision(&mut state, now, RATE_LIMIT_WINDOW),
        EmitDecision::Emit { .. }
    ));
    // 放行后重新进入窗口期：紧随其后的调用再次被抑制。
    assert!(matches!(
        limited_decision(
            &mut state,
            now + Duration::from_millis(1),
            RATE_LIMIT_WINDOW
        ),
        EmitDecision::Suppress
    ));
}

#[test]
fn short_source_strips_paths() {
    assert_eq!(short_source("src\\commands\\playback.rs"), "playback.rs");
    assert_eq!(
        short_source("src/renderer/vslib_processor.rs"),
        "vslib_processor.rs"
    );
    assert_eq!(short_source("plain.rs"), "plain.rs");
}

/// 【为什么钉这条】动态键限流是"每个错误原因各自限流"的实现基础：两个不同的键
/// 必须各自计数，否则方法名不同的两类失败会互相把对方挤掉。
#[test]
fn dynamic_keys_are_limited_independently() {
    let mut map: HashMap<String, RateLimitState> = HashMap::new();
    let now = Instant::now();
    let decide = |map: &mut HashMap<String, RateLimitState>, key: &str, at: Instant| {
        let state = map.entry(key.to_owned()).or_insert_with(|| RateLimitState {
            last_emit: None,
            suppressed: 0,
        });
        limited_decision(state, at, RATE_LIMIT_WINDOW)
    };
    // 键 A 首条放行，同窗口内第二条抑制。
    assert!(matches!(
        decide(&mut map, "a", now),
        EmitDecision::Emit { .. }
    ));
    assert!(matches!(
        decide(&mut map, "a", now + Duration::from_millis(10)),
        EmitDecision::Suppress
    ));
    // 键 B 完全不受 A 的影响：它自己的第一条必须放行。
    assert!(matches!(
        decide(&mut map, "b", now + Duration::from_millis(10)),
        EmitDecision::Emit { .. }
    ));
}

/// 【为什么钉这条】表必须**有界**：一个持续报错的宿主会造出成千上万个不同键，
/// 无界表就是把"日志刷屏"换成了"内存泄漏"。淘汰策略必须真的回收条目。
#[test]
fn dynamic_key_table_evicts_the_stalest_when_full() {
    let mut map: HashMap<String, RateLimitState> = HashMap::new();
    let base = Instant::now();
    // 填满到上限，键 i 的 last_emit 递增 ⇒ 键 0 最旧。
    for index in 0..DYNAMIC_KEY_CAPACITY {
        map.insert(
            format!("key-{index}"),
            RateLimitState {
                last_emit: Some(base + Duration::from_millis(index as u64)),
                suppressed: 0,
            },
        );
    }
    assert_eq!(map.len(), DYNAMIC_KEY_CAPACITY);
    evict_stalest(&mut map);
    assert_eq!(map.len(), DYNAMIC_KEY_CAPACITY - 1, "必须真的回收一条");
    assert!(!map.contains_key("key-0"), "最久未见的键应被淘汰");
    assert!(map.contains_key(&format!("key-{}", DYNAMIC_KEY_CAPACITY - 1)));
}

/// 【为什么钉这条】边沿触发是"降低调用密度"的唯一实现：稳态下重复调用必须**一条都
/// 不打**，值变了才打。它替代的不是限流，而是"每 tick 打一行"。
#[test]
fn record_change_reports_only_the_edges() {
    let mut map: HashMap<String, u64> = HashMap::new();
    assert!(record_change(&mut map, "k", 7), "第一次必须输出");
    assert!(!record_change(&mut map, "k", 7), "同一个值不得重复输出");
    assert!(record_change(&mut map, "k", 8), "值变了必须输出");
    assert!(record_change(&mut map, "other", 8), "不同的键各自独立");
}

/// 键来自运行期数据时表必须有界（与动态键限流同一套纪律）。
#[test]
fn the_edge_table_is_bounded() {
    let mut map: HashMap<String, u64> = HashMap::new();
    for index in 0..(DYNAMIC_KEY_CAPACITY * 2) {
        record_change(&mut map, &format!("k-{index}"), index as u64);
    }
    assert_eq!(map.len(), DYNAMIC_KEY_CAPACITY, "表必须被容量上限截住");
}

/// 汇总行的形状：一眼能看出这一轮"建了几条、跳了几条、缺了几条"。
#[test]
fn the_pass_summary_names_every_counter() {
    assert_eq!(
        format_pass_summary("pitch:emit", &[("built", 104), ("missed", 2)]),
        "[pitch:emit] pass built=104 missed=2"
    );
}
