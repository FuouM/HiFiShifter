use super::*;

fn segment(origin: i64, values: &[f32]) -> Segment {
    Segment {
        origin,
        sample_rate: 48_000,
        planes: vec![values.to_vec(), values.to_vec()],
        filled: values.len(),
        loss: SegmentLoss::First,
        loop_start: None,
        loop_end: None,
        pass_id: 0,
        source_key: None,
        peak: [0.0; 2],
        closed: ClosedReason::Stopped,
        coverage: std::array::from_fn(|_| 0..0),
        coverage_len: 0,
        coverage_overrun: false,
        _reservation: None,
    }
}

/// 每个用例一个独立目录。
///
/// 【为什么不用 uuid】`uuid` 不是本 crate 的直接依赖（它由 `ara2-bridge` 间接带入），
/// 为一个测试目录去加依赖不值得。进程号 + 单调计数在单个测试进程内已经唯一。
fn temp_dir() -> PathBuf {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hfs-sidecar-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 内容身份只由 PCM 决定：同内容同 hash，不同内容不同 hash；take 号不参与。
#[test]
fn content_hash_is_content_addressed() {
    let first = vec![segment(0, &[0.1, 0.2])];
    let same = vec![segment(99, &[0.1, 0.2])];
    let different = vec![segment(0, &[0.1, 0.3])];
    assert_eq!(content_hash(&first), content_hash(&same));
    assert_ne!(content_hash(&first), content_hash(&different));
}

/// 往返：几何、采样率与样本值必须逐位一致。
#[test]
fn a_round_trip_preserves_geometry_and_samples() {
    let dir = temp_dir();
    let segments = vec![segment(0, &[0.25, -0.5, 0.75]), segment(9600, &[1.0, 0.0])];
    let path = write(&dir, 7, &segments).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].origin, 0);
    assert_eq!(restored[0].sample_rate, 48_000);
    assert_eq!(restored[0].planes[0], vec![0.25, -0.5, 0.75]);
    assert_eq!(restored[0].planes[1], vec![0.25, -0.5, 0.75]);
    assert_eq!(restored[1].origin, 9600);
    assert_eq!(restored[1].planes[0], vec![1.0, 0.0]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **截断必须被发现**：半个文件不能被当成完整音频载入。
///
/// 【为什么这是最重要的一条】截断是磁盘满与进程被杀最常见的后果，而它留下的
/// 文件在结构上"看起来合法" —— 没有摘要校验就会被读成一段被砍掉的录音，
/// 用户听得到、但听不全，且没有任何提示。
#[test]
fn a_truncated_file_is_rejected_instead_of_read_as_half_audio() {
    let dir = temp_dir();
    let path = write(&dir, 1, &[segment(0, &[0.1, 0.2, 0.3, 0.4])]).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    std::fs::write(&path, &bytes[..bytes.len() - 12]).unwrap();
    let error = read(&path).unwrap_err();
    assert!(
        error.contains("digest") || error.contains("truncated"),
        "必须明确报出文件不完整，而不是返回半段音频：{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 内容被改写（哪怕一个字节）也必须被发现。
#[test]
fn a_corrupted_payload_is_rejected() {
    let dir = temp_dir();
    let path = write(&dir, 2, &[segment(0, &[0.1, 0.2])]).unwrap();
    let mut bytes = std::fs::read(&path).unwrap();
    let last_sample = bytes.len() - DIGEST_LEN - 1;
    bytes[last_sample] ^= 0xFF;
    std::fs::write(&path, &bytes).unwrap();
    assert!(read(&path).unwrap_err().contains("digest"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 不是 sidecar 的文件被明确拒绝，而不是按巧合解析出内容。
#[test]
fn a_foreign_file_is_rejected() {
    let dir = temp_dir();
    let path = dir.join("foreign.hfscap");
    std::fs::write(&path, vec![0u8; 128]).unwrap();
    assert!(read(&path).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// **重置前构建留下的旧文件必须被明确拒绝，且错误要可执行。**
///
/// 【为什么这条取代了原来的两条版本兼容测试】格式已重置（见模块头）：
/// v1..v5 的读路径与 `Segment::migrated_from_v4` 一起删掉了。留下的唯一义务是
/// 别把旧文件**误读**成新文件 —— 魔数变了，所以这里钉住"报错且说清怎么办"。
#[test]
fn a_pre_reset_sidecar_is_rejected_with_an_actionable_error() {
    let dir = temp_dir();
    let path = dir.join("legacy.hfscap");
    // 旧魔数 + 旧版本号 + 一段几何，摘要按新规则附在尾部（这样摘要校验会通过，
    // 真正被检验的是魔数/版本判据本身）。
    let mut payload = Vec::new();
    payload.extend_from_slice(b"HFSXFER1");
    payload.extend_from_slice(&5_u32.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes());
    let digest = blake3::hash(&payload);
    payload.extend_from_slice(digest.as_bytes());
    std::fs::write(&path, payload).unwrap();

    let error = read(&path).unwrap_err();
    assert!(
        error.contains("not a HiFiShifter capture sidecar")
            && error.contains("delete it or re-capture"),
        "旧文件必须被明确拒绝并给出下一步：{error}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// 写入是原子的：失败不会留下半个目标文件。
#[test]
fn a_successful_write_leaves_no_partial_file_behind() {
    let dir = temp_dir();
    let path = write(&dir, 3, &[segment(0, &[0.5])]).unwrap();
    assert!(path.exists());
    assert!(
        !path.with_extension(TEMP_EXT).exists(),
        "临时文件必须已被改名消费掉"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// **同一个 take 号写两次不得互相覆盖，也不得跨工程串味。**
///
/// 【为什么这条是回归】`take_id` 是插件实例级计数器：两个不同的宿主工程各自
/// 录第一个 take，都叫 `take-1`，而它们共用同一个缓存目录。只按号命名时后写的
/// 会覆盖先写的 —— 打开第一个工程会读到第二个工程的音频，且没有任何报错。
#[test]
fn two_takes_with_the_same_id_do_not_overwrite_each_other() {
    let dir = temp_dir();
    let first = write(&dir, 12, &[segment(0, &[0.1])]).unwrap();
    let second = write(&dir, 12, &[segment(0, &[0.9])]).unwrap();
    assert_ne!(first, second, "同号 take 必须落在不同文件上");
    assert_eq!(read(&first).unwrap()[0].planes[0], vec![0.1]);
    assert_eq!(read(&second).unwrap()[0].planes[0], vec![0.9]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **删除必须真的把文件从磁盘上拿掉**：这是"回收站改永久删除"的回归。
///
/// 【为什么值得一条测试】此前 `remove` 走 `trash::delete`，文件只是换了位置；
/// 这条断言把"删完之后路径不存在"钉成契约，防止以后有人把回收站语义加回来。
#[test]
fn remove_deletes_the_file_from_disk() {
    let dir = temp_dir();
    let path = write(&dir, 8, &[segment(0, &[0.5])]).unwrap();
    remove(&path);
    assert!(!path.exists(), "删除后文件必须从磁盘上消失");
    assert!(dir.exists(), "只删文件，不删 sidecar 目录");
    let _ = std::fs::remove_dir_all(&dir);
}

/// 目标文件本来就不在时，删除不算失败（清单可能指向另一台机器的路径）。
#[test]
fn removing_a_missing_file_is_not_an_error() {
    let dir = temp_dir();
    remove(&dir.join("never-written.hfscap"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// 循环 pass 的起点必须原样往返；`None` 也必须原样回来。
#[test]
fn a_round_trip_preserves_the_loop_start_metadata() {
    let dir = temp_dir();
    let mut looped = segment(0, &[0.1, 0.2]);
    looped.loop_start = Some(9_600);
    looped.loop_end = Some(19_200);
    let plain = segment(4, &[0.3]);
    let path = write(&dir, 4, &[looped, plain]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, Some(19_200));
    assert_eq!(restored[1].loop_start, None);
    assert_eq!(restored[1].loop_end, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **循环区域终点必须原样往返。**
///
/// 【为什么必须与起点一起测】投影按 `(loop_start, loop_end)` 分组；只往返
/// 起点会让"同一位置、不同循环长度"的两次录制重新变成同一个区域。
#[test]
fn sidecar_round_trips_loop_end() {
    let dir = temp_dir();
    let mut looped = segment(0, &[0.1, 0.2]);
    looped.loop_start = Some(9_600);
    looped.loop_end = Some(19_200);
    let plain = segment(4, &[0.3]);
    let path = write(&dir, 8, &[looped, plain]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, Some(19_200));
    assert_eq!(restored[1].loop_start, None);
    assert_eq!(restored[1].loop_end, None);
    let _ = std::fs::remove_dir_all(&dir);
}

/// **v2 sidecar（没有 `loop_end` 字段）仍然能读。**
///
/// 【为什么必须保留这条兼容】v2 是本次改动之前构建写出的格式；用户的旧工程
/// 里已经有这些文件。读不出来等于"打开旧工程录音全没了"。v2 的 `loop_end`
/// 按 `None` 处理，投影退化为按起点分组、组内最大段尾作区域终点。
#[test]
fn sidecar_v2_still_reads_with_loop_end_none() {
    let dir = temp_dir();
    let path = dir.join("v2.hfscap");
    let mut payload = Vec::new();
    payload.extend_from_slice(MAGIC);
    payload.extend_from_slice(&2_u32.to_le_bytes());
    let content = [7_u8; 32];
    payload.extend_from_slice(&content);
    payload.extend_from_slice(&1_u32.to_le_bytes());
    // 段：origin=0, rate=48000, channels=1, frames=2, loop_start=9600
    payload.extend_from_slice(&0_i64.to_le_bytes());
    payload.extend_from_slice(&48_000_u32.to_le_bytes());
    payload.extend_from_slice(&1_u32.to_le_bytes());
    payload.extend_from_slice(&2_u64.to_le_bytes());
    payload.extend_from_slice(&9_600_i64.to_le_bytes());
    payload.extend_from_slice(&0_u32.to_le_bytes()); // coverage 区间数
    payload.extend_from_slice(&0.25_f32.to_le_bytes());
    payload.extend_from_slice(&(-0.5_f32).to_le_bytes());
    let digest = blake3::hash(&payload);
    payload.extend_from_slice(digest.as_bytes());
    std::fs::write(&path, payload).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].loop_start, Some(9_600));
    assert_eq!(restored[0].loop_end, None, "v2 没有区域终点");
    assert_eq!(restored[0].planes[0], vec![0.25, -0.5]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 覆盖区间必须原样往返 —— 它是"我们没有这一段"的唯一证据。
#[test]
fn a_round_trip_preserves_the_coverage_ranges() {
    let dir = temp_dir();
    let mut holed = segment(0, &[0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
    holed.coverage[0] = 0..2;
    holed.coverage[1] = 4..6;
    holed.coverage_len = 2;
    let path = write(&dir, 5, &[holed]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].coverage_len, 2);
    assert_eq!(restored[0].coverage[0], 0..2);
    assert_eq!(restored[0].coverage[1], 4..6);
    let _ = std::fs::remove_dir_all(&dir);
}

/// 覆盖槽位溢出时退化为"整段都算录到"，而不是写出一份读不回来的文件。
#[test]
fn an_overrun_coverage_writes_zero_ranges() {
    let dir = temp_dir();
    let mut overrun = segment(0, &[0.1, 0.2]);
    overrun.coverage[0] = 0..1;
    overrun.coverage_len = 1;
    overrun.coverage_overrun = true;
    let path = write(&dir, 6, &[overrun]).unwrap();
    let restored = read(&path).unwrap();
    assert_eq!(restored[0].coverage_len, 0, "溢出 ⇒ 整段都算录到");
    let _ = std::fs::remove_dir_all(&dir);
}
