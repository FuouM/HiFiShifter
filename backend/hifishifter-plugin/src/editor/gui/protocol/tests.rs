use super::*;

fn view() -> serde_json::Value {
    serde_json::json!({"version":1,"viewId":"view-1","id":7,"command":"ping"})
}

/// Invariant: a request needs the right version, view and id at the same time. Each platform
/// implements its own callback; a missed field would let another view's receipt or a late request
/// from a previous instance land here (cross-talk, not a crash).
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
    // Oversized messages are rejected before parsing, so the host UI thread never parses them.
    let oversized = format!("{{\"pad\":\"{}\"}}", "x".repeat(MAX_MESSAGE_BYTES));
    assert!(parse_request(&oversized, "view-1").is_none());
}

/// Invariant: `.js` is `text/javascript` and `.wasm` is `application/wasm`. A wrong type gives no
/// browser error, only a refusal to execute: a blank page with nothing in the log.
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
    // Uppercase extensions come from user file systems; still return the right type.
    assert_eq!(mime_for(Path::new("A/B/INDEX.JS")), "text/javascript");
}

/// Invariant: the custom scheme serves only real files under `Resources/frontend`.
#[test]
fn asset_requests_cannot_escape_the_frontend_folder() {
    let root = std::env::temp_dir().join(format!("hfs-asset-{}", std::process::id()));
    std::fs::create_dir_all(root.join("assets")).unwrap();
    std::fs::write(root.join("plugin.html"), "<html></html>").unwrap();
    std::fs::write(root.join("assets/app.js"), "1").unwrap();
    // Sibling directory: a plain prefix match would treat it as under root.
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
    // Another absolute-path form: an existing system file.
    assert!(resolve_asset(&root, "/etc/passwd").is_none());

    std::fs::remove_dir_all(&root).ok();
    std::fs::remove_dir_all(&sibling).ok();
}

/// Invariant: no character in a receipt can change the structure of the JS expression. The path
/// carries user data, and one unescaped quote would turn "deliver a receipt" into "run a script".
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
    // No unescaped quote may appear except the outermost two.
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
    // Unescape back to the original JSON text, the most direct proof of the semantics. Single
    // pass instead of chained `replace`: order matters (folding `\'` first corrupts `\\\'`).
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

/// Invariant: only the bundle's origin may be navigated to.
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
