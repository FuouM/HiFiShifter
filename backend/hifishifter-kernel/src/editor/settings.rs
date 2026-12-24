//! Partial UI-config patch merging; neither plugin nor standalone app may reset other settings
//! when a single item is saved.

/// Top-level keys that need a deep merge (nested sub-keys overwritten one by one). Public
/// because the standalone app's `commands/ui_settings.rs` holds a second copy of this list, and
/// only a test there asserts the two are equal.
pub const DEEP_MERGE_KEYS: &[&str] = &[
    "timelineSnap",
    "renderCache",
    "channelImportPolicy",
    "notebook",
    "dock",
    // The ARA layout has the same shape and meaning as the app's `dock`, so it needs sub-key
    // merging too; if missed, changing one behavior switch in the plugin wipes the whole layout.
    "dockPlugin",
    // Mobile layout. If missed, one behavior switch wipes the whole layout, and mobile users
    // (no drag docking) are the least able to re-arrange it.
    "dockMobile",
    // Plugin music context (scale): also an object; a partial save must not wipe sibling keys.
    "pluginMusicalContext",
    "search",
    "penInput",
    // Agent MCP 的持久化首选项也是嵌套对象；用户只改其中一个开关时不得抹掉其余字段。
    "mcp",
];

/// Keeps the original app's one-level deep-merge semantics; touches no device, file path or
/// process-global model config.
pub fn merge(mut base: serde_json::Value, patch: &serde_json::Value) -> serde_json::Value {
    const DEEP: &[&str] = DEEP_MERGE_KEYS;
    if let (serde_json::Value::Object(base), serde_json::Value::Object(patch)) = (&mut base, patch)
    {
        for (key, value) in patch {
            if DEEP.contains(&key.as_str()) {
                match base.get_mut(key) {
                    Some(serde_json::Value::Object(current)) => {
                        if let serde_json::Value::Object(next) = value {
                            for (key, value) in next {
                                current.insert(key.clone(), value.clone());
                            }
                        }
                    }
                    _ => {
                        base.insert(key.clone(), value.clone());
                    }
                }
            } else {
                base.insert(key.clone(), value.clone());
            }
        }
    }
    base
}
