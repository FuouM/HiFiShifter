use super::*;
use serde_json::json;

/// **不变量：表里的每一项都能解析回自己。**
#[test]
fn every_code_round_trips_through_parse() {
    for code in CODES {
        let parsed = KeyCode::parse(code).expect(code);
        assert_eq!(parsed.as_str(), *code);
    }
}

/// **不变量：表外一律拒绝。**
///
/// 【为什么钉死】"不猜、不近似"是这个模块唯一的防御：一次猜测就是把一个用户没按的
/// 键送到宿主手里。可打印字符（`KeyA` / `Digit1`）与旧版的小写 token 都在表外。
#[test]
fn codes_outside_the_table_are_refused() {
    for code in [
        "KeyA",
        "Digit1",
        "Semicolon",
        "space",
        "SPACE",
        "F25",
        "F0",
        "Numpad10",
        "",
    ] {
        assert_eq!(KeyCode::parse(code), None, "{code:?}");
    }
}

/// 表内取值必须两两不同，且顺序稳定（前端逐项比对依赖它）。
#[test]
fn the_table_has_no_duplicates() {
    let mut names: Vec<&str> = relayable_codes().collect();
    let count = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), count, "键表里出现了重复项");
}

/// 载荷解析：缺修饰字段按"没按"处理，未知 code 直接拒绝。
#[test]
fn strokes_parse_from_ipc_payloads() {
    assert_eq!(
        Stroke::from_json(&json!({"code": "Space"})),
        Some(Stroke {
            code: KeyCode::parse("Space").unwrap(),
            ctrl: false,
            shift: false,
            alt: false,
            meta: false,
        })
    );
    assert_eq!(
        Stroke::from_json(&json!({"code": "F2", "shift": true})),
        Some(Stroke {
            code: KeyCode::parse("F2").unwrap(),
            ctrl: false,
            shift: true,
            alt: false,
            meta: false,
        })
    );
    assert_eq!(Stroke::from_json(&json!({"code": "KeyA"})), None);
    assert_eq!(Stroke::from_json(&json!({})), None);
    // 旧协议的 `key` 字段不再被接受：宁可让前端回落到旧文案，也不猜它的含义。
    assert_eq!(Stroke::from_json(&json!({"key": "space"})), None);
}

/// 集合只收表内、去重，且超长载荷被截断而不是被接受。
#[test]
fn the_owned_set_is_bounded_and_deduplicated() {
    let set = OwnedStrokes::from_json(&json!([
        {"code": "Space"},
        {"code": "Space"},
        {"code": "Enter"},
        {"code": "KeyA"},
        {"code": "Space", "ctrl": true},
    ]));
    assert_eq!(set.len(), 3, "Space / Enter / Ctrl+Space 各一条，KeyA 被拒");
    assert!(set.contains(&Stroke {
        code: KeyCode::parse("Space").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    }));

    let many = json!((0..256)
        .map(|_| json!({"code": "Space"}))
        .collect::<Vec<_>>());
    assert_eq!(OwnedStrokes::from_json(&many).len(), 1);
    assert!(OwnedStrokes::from_json(&json!([])).is_empty());
}

/// **一致性闸只拦入口 B。**
///
/// 【为什么钉死】入口 A 的键按定义都在占用集合里（两者来自同一份键位表）；
/// 闸门若不分入口，Space/方向键的"能力被拒就还给宿主"就会被 100% 拒死，
/// 让路的主场景整体失效 —— 这是真实的回归形状，必须由测试钉住。
#[test]
fn the_gate_blocks_unbound_relays_only() {
    let space = Stroke {
        code: KeyCode::parse("Space").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };
    let home = Stroke {
        code: KeyCode::parse("Home").unwrap(),
        ctrl: false,
        shift: false,
        alt: false,
        meta: false,
    };
    let owned = OwnedStrokes::from_json(&json!([{"code": "Space"}]));

    // 入口 A（带 action）：键即使已占用也放行 —— 能力矩阵显式审过的白名单。
    assert!(!owned.blocks_unbound_relay("transport.playPause", &space));
    // 入口 A 且集合未发布：同样放行（豁免与集合内容无关）。
    assert!(!OwnedStrokes::default().blocks_unbound_relay("transport.playPause", &space));

    // 入口 B：已占用 → 拒（闸门存在的意义：防两侧键表漂移）。
    assert!(owned.blocks_unbound_relay("", &space));
    // 入口 B：未占用 → 放行。
    assert!(!owned.blocks_unbound_relay("", &home));
    // 入口 B 且集合未发布 → 保守拒绝一切（方向不变）。
    assert!(OwnedStrokes::default().blocks_unbound_relay("", &home));
}
