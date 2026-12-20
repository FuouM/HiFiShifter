use super::*;

#[test]
fn a_round_trip_preserves_both_halves() {
    let state = ComponentState {
        edits: vec![1, 2, 3, 4],
        capture: Some(br#"{"version":1,"takes":[]}"#.to_vec()),
        capture_edits: Some(br#"{"params_by_root_track":{}}"#.to_vec()),
    };
    let decoded = ComponentState::decode(&state.encode()).unwrap();
    assert_eq!(decoded, state);
}

/// 没有 Capture 数据的实例往返后仍然是 `None`（而不是空 `Some`）。
#[test]
fn an_instance_without_capture_data_round_trips_to_none() {
    let state = ComponentState {
        edits: vec![9, 9],
        capture: None,
        capture_edits: None,
    };
    assert_eq!(ComponentState::decode(&state.encode()).unwrap(), state);
}

/// **重置前构建写下的载荷必须被明确拒绝，而不是被"读成没有编辑"。**
///
/// 【为什么这条取代了原来的 v1 兼容测试】格式已重置（见文件头）：v1（少了
/// `capture_edits` 段）不再存在。留一条"按剩余长度判断"的分支，只会把**截断**
/// 误读成"这个实例没有 Capture 编辑"—— 那是静默的数据丢失。
#[test]
fn a_pre_reset_container_is_rejected_instead_of_losing_the_edits() {
    let edits = b"edit-bytes";
    let capture = br#"{"version":1,"takes":[]}"#;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(MAGIC);
    // 旧版本号（重置前是 2）。
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&(edits.len() as u32).to_le_bytes());
    bytes.extend_from_slice(edits);
    bytes.extend_from_slice(&(capture.len() as u32).to_le_bytes());
    bytes.extend_from_slice(capture);

    let error = ComponentState::decode(&bytes).unwrap_err();
    assert!(
        error.contains("different build of this plug-in"),
        "错误要指向可执行的结论：{error}"
    );
}

/// **历史格式必须仍然可读**：用户已经存过的工程里就是裸的 `EditState` 字节。
///
/// 【为什么这是本文件最重要的一条】读不出来的后果是把用户已有的编辑弄丢 ——
/// 而那个字节块在磁盘上、在宿主工程里，改不回来。
#[test]
fn a_legacy_blob_is_read_as_a_bare_edit_state() {
    let legacy = b"some older edit state bytes";
    let decoded = ComponentState::decode(legacy).unwrap();
    assert_eq!(decoded.edits, legacy);
    assert_eq!(decoded.capture, None);
}

/// 更短的块（空 state）也不能被误判成容器。
#[test]
fn a_short_blob_is_not_mistaken_for_a_container() {
    assert_eq!(ComponentState::decode(b"").unwrap().edits, Vec::<u8>::new());
    assert_eq!(
        ComponentState::decode(b"HFS").unwrap().edits,
        b"HFS".to_vec()
    );
}

/// 未来版本必须被明确拒绝，而不是按当前版本硬解析。
#[test]
fn a_newer_version_is_rejected_with_an_explanation() {
    let mut bytes = ComponentState {
        edits: vec![1],
        capture: None,
        capture_edits: None,
    }
    .encode();
    bytes[8..12].copy_from_slice(&99u32.to_le_bytes());
    let error = ComponentState::decode(&bytes).unwrap_err();
    assert!(
        error.contains("different build of this plug-in"),
        "错误要指向可执行的结论：{error}"
    );
}

/// 截断的容器被明确拒绝，不返回半个 `EditState`。
#[test]
fn a_truncated_container_is_rejected() {
    let bytes = ComponentState {
        edits: vec![1, 2, 3, 4, 5, 6],
        capture: Some(vec![7, 8]),
        capture_edits: Some(vec![9, 10, 11]),
    }
    .encode();
    assert!(ComponentState::decode(&bytes[..bytes.len() - 3]).is_err());
}
