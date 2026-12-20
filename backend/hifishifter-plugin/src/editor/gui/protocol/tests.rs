use super::*;

fn view() -> serde_json::Value {
    serde_json::json!({"version":1,"viewId":"view-1","id":7,"command":"ping"})
}

/// **不变量：版本/视图/编号三者同时正确才算一条请求。**
///
/// 【为什么钉死】三个平台各自实现回调，任何一处少判一个字段，都会让"另一个视图的
/// 回执"或"上一个实例的迟到请求"落到本视图上 —— 那是串消息，不是崩溃，所以只能
/// 靠这条测试守住。
#[test]
fn a_request_needs_version_view_and_a_bounded_id() {
    let text = view().to_string();
    assert!(parse_request(&text, "view-1").is_some());

    for broken in [
        serde_json::json!({"version":2,"viewId":"view-1","id":7}),
        serde_json::json!({"version":1,"viewId":"view-2","id":7}),
        serde_json::json!({"version":1,"viewId":"view-1","id":0}),
        serde_json::json!({"version":1,"viewId":"view-1","id":MAX_ID + 1}),
        serde_json::json!({"version":1,"viewId":"view-1"}),
        serde_json::json!({"version":1,"viewId":"view-1","id":"7"}),
    ] {
        assert!(
            parse_request(&broken.to_string(), "view-1").is_none(),
            "{broken}"
        );
    }
    assert!(parse_request("not json", "view-1").is_none());
    // 上限之上的消息在解析前就被拒：不做 JSON 解析就等于不给宿主 UI 线程机会。
    let oversized = format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_MESSAGE_BYTES));
    assert!(parse_request(&oversized, "view-1").is_none());
}

/// **不变量：`.js` 必须是 `text/javascript`，`.wasm` 必须是 `application/wasm`。**
///
/// 【为什么钉死】这两条错了，浏览器**不会报错**，只会拒绝执行 —— 用户看到的是白屏，
/// 日志里什么都没有。这是本方案里最贵的一类缺陷，所以给它一条测试。
#[test]
fn module_and_wasm_mime_types_are_exact() {
    assert_eq!(mime_for(Path::new("a/b/plugin.html")), "text/html");
    assert_eq!(
        mime_for(Path::new("a/b/index-abc123.js")),
        "text/javascript"
    );
    assert_eq!(mime_for(Path::new("a/b/mod.mjs")), "text/javascript");
    assert_eq!(mime_for(Path::new("a/b/style.css")), "text/css");
    assert_eq!(
        mime_for(Path::new("a/b/kernel_bg.wasm")),
        "application/wasm"
    );
    assert_eq!(mime_for(Path::new("a/b/font.woff2")), "font/woff2");
    assert_eq!(mime_for(Path::new("a/b/noext")), "application/octet-stream");
    // 大写扩展名来自用户文件系统，不是我们的产物；仍然要给出正确类型。
    assert_eq!(mime_for(Path::new("A/B/INDEX.JS")), "text/javascript");
}

/// **不变量：自定义 scheme 只服务 `Resources/frontend` 之下的真实文件。**
#[test]
fn asset_requests_cannot_escape_the_frontend_folder() {
    let root = std::env::temp_dir().join(format!("hfs-asset-{}", std::process::id()));
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("plugin.html"), "<html></html>").unwrap();
    std::fs::write(root.join("assets/app.js"), "1").unwrap();
    // 兄弟目录：前缀匹配会把它当成"在 root 之下"。
    let sibling = root.with_extension("evil");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::write(sibling.join("secret.js"), "2").unwrap();

    assert!(resolve_asset(&root, "/plugin.html").is_some());
    assert!(resolve_asset(&root, "/assets/app.js").is_some());
    assert!(resolve_asset(&root, "assets/app.js").is_some());

    for bad in [
        "/../secret.js",
        "/assets/../../secret.js",
        "/./plugin.html",
        "/",
        "",
        "/assets",
        "/nope.js",
        "/assets//app.js",
    ] {
        assert!(resolve_asset(&root, bad).is_none(), "{bad}");
    }
    // 绝对路径的另一种写法：直接给一个存在的系统文件。
    assert!(resolve_asset(&root, "/etc/passwd").is_none());

    std::fs::remove_dir_all(&root).ok();
    std::fs::remove_dir_all(&sibling).ok();
}

/// **不变量：回执里的任意字符都不会改变 JS 表达式的结构。**
///
/// 【为什么钉死】这条链路上带着用户数据（片段名、路径、错误文本）。一个没转义的
/// 引号就能把"投递一条回执"变成"执行一段脚本"。
#[test]
fn delivery_expressions_survive_hostile_payloads() {
    let payload = serde_json::json!({
        "name": "it's a \\ test",
        "path": "C:\\Users\\someone\\a.wav",
        "note": "line1\nline2\u{2028}end",
    })
    .to_string();
    let expression = js_expression(&payload);
    assert!(expression.starts_with("window.__hfsDeliver(JSON.parse('"));
    assert!(expression.ends_with("'))"));
    // 表达式里不能出现未转义的引号（除了最外层那两个）。
    let inner = &expression["window.__hfsDeliver(JSON.parse('".len()..expression.len() - 3];
    let mut escaped = false;
    for character in inner.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' => escaped = true,
            '\'' => panic!("an unescaped quote escaped into the expression"),
            _ => {}
        }
    }
    assert!(!escaped, "the payload must not end with a lone backslash");
    // 反解析回原 JSON 文本：这是"表达式语义等于一条回执"的最直接证据。
    // 【为什么单遍扫描而不是一串 `replace`】顺序敏感：先把 `\'` 折成 `'` 再折
    // `\\\\` 会把 `\\\'` 折坏。单遍扫描没有顺序问题。
    let mut unescaped = String::new();
    let mut chars = inner.chars();
    while let Some(character) = chars.next() {
        if character != '\\' {
            unescaped.push(character);
            continue;
        }
        match chars.next() {
            Some('\'') => unescaped.push('\''),
            Some('\\') => unescaped.push('\\'),
            Some('n') => unescaped.push('\n'),
            Some('r') => unescaped.push('\r'),
            Some('u') => {
                let mut digits = String::new();
                for _ in 0..4 {
                    digits.extend(chars.next());
                }
                let code = u32::from_str_radix(&digits, 16).expect("a four-digit escape");
                unescaped.push(char::from_u32(code).expect("a valid scalar value"));
            }
            other => panic!("unexpected escape: {other:?}"),
        }
    }
    assert_eq!(unescaped, payload);
}

/// **不变量：只有本 bundle 的 origin 可以导航。**
#[test]
fn only_the_bundle_origin_may_navigate() {
    assert!(is_allowed_navigation(PAGE_URL));
    assert!(is_allowed_navigation("hfs-plugin://local/plugin.html?v=1"));
    for bad in [
        "https://hifishifter.invalid/plugin.html",
        "hfs-plugin://evil/plugin.html",
        "file:///etc/passwd",
        "about:blank",
        "hfs-plugin:/local/plugin.html",
    ] {
        assert!(!is_allowed_navigation(bad), "{bad}");
    }
}
