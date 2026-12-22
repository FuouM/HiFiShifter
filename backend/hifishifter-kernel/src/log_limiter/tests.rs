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
    // The next one after the window expires passes, carrying the last window's suppressed count.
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
    // After passing, a new window starts: the immediately following call is suppressed again.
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

/// Dynamic-key limiting is the basis of per-error-reason limiting: two different keys must
/// count separately, or failures of different methods would crowd each other out.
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
    // Key A's first passes, the second in the same window is suppressed.
    assert!(matches!(
        decide(&mut map, "a", now),
        EmitDecision::Emit { .. }
    ));
    assert!(matches!(
        decide(&mut map, "a", now + Duration::from_millis(10)),
        EmitDecision::Suppress
    ));
    // Key B is unaffected by A: its own first must pass.
    assert!(matches!(
        decide(&mut map, "b", now + Duration::from_millis(10)),
        EmitDecision::Emit { .. }
    ));
}

/// The table must be bounded: a host that keeps failing creates thousands of distinct keys,
/// and an unbounded table trades log spam for a memory leak. Eviction must really reclaim entries.
#[test]
fn dynamic_key_table_evicts_the_stalest_when_full() {
    let mut map: HashMap<String, RateLimitState> = HashMap::new();
    let base = Instant::now();
    // Fill to the cap; key i's last_emit increases ⇒ key 0 is the oldest.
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

/// Edge triggering is the only way call density is reduced: repeated calls in steady state
/// must print nothing, only a changed value prints. It replaces "one line per tick".
#[test]
fn record_change_reports_only_the_edges() {
    let mut map: HashMap<String, u64> = HashMap::new();
    assert!(record_change(&mut map, "k", 7), "第一次必须输出");
    assert!(!record_change(&mut map, "k", 7), "同一个值不得重复输出");
    assert!(record_change(&mut map, "k", 8), "值变了必须输出");
    assert!(record_change(&mut map, "other", 8), "不同的键各自独立");
}

/// With keys from runtime data the table must be bounded (same discipline as dynamic-key limiting).
#[test]
fn the_edge_table_is_bounded() {
    let mut map: HashMap<String, u64> = HashMap::new();
    for index in 0..(DYNAMIC_KEY_CAPACITY * 2) {
        record_change(&mut map, &format!("k-{index}"), index as u64);
    }
    assert_eq!(map.len(), DYNAMIC_KEY_CAPACITY, "表必须被容量上限截住");
}

/// Shape of the summary line: shows at a glance how many were built, skipped and missing.
#[test]
fn the_pass_summary_names_every_counter() {
    assert_eq!(
        format_pass_summary("pitch:emit", &[("built", 104), ("missed", 2)]),
        "[pitch:emit] pass built=104 missed=2"
    );
}
