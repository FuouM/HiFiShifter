use super::*;

const TAKE: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";
const SIBLING: &str = "{DDDDDDDD-1111-2222-3333-444444444444}";

fn chunk() -> String {
    format!(
            "<ITEM\nPOSITION 0\nLENGTH 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\nSOFFS 0\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n"
        )
}

/// 多 take item：本 take 在前、兄弟 take 在后（各自带自己的 SOURCE 与包络）。
fn multi_take_chunk() -> String {
    format!(
        "<ITEM\nPOSITION 0\nLENGTH 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 0\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n\
             TAKE\nGUID {SIBLING}\nSOFFS 3\n<PITCHENV\n  PT 0 5 0\n>\n\
             <SOURCE WAVE\nFILE \"b.wav\"\n>\n>\n"
    )
}

/// 没有包络是常态：读成空、且 present 为假。
#[test]
fn a_take_without_an_envelope_reads_as_absent() {
    let pitch = read_take_pitch(&chunk(), TAKE).unwrap();
    assert!(!pitch.present);
    assert!(pitch.points.is_empty());
}

/// 写入 → 读回：点与值逐位一致，且块前的原文一字不改。
#[test]
fn writing_and_reading_the_envelope_round_trips() {
    let points = [
        EnvelopePoint::new(0.0, 0.0),
        EnvelopePoint::new(0.5, 2.0),
        EnvelopePoint::new(1.0, 2.0),
    ];
    let text = rewrite_take_pitch(&chunk(), TAKE, &points).unwrap();
    assert!(text.contains("<PITCHENV"));
    assert!(text.contains("DEFSHAPE 0 3 -1"), "{text}");
    assert!(text.contains("PT 0.50000000000000000 2.00000000000000000 0"));
    let read = read_take_pitch(&text, TAKE).unwrap();
    assert!(read.present);
    assert_eq!(read.points, points);
    // 原有字段逐字保留。
    assert!(text.contains("SOFFS 0"));
    assert!(text.contains("FILE \"a.wav\""));
}

/// 空列表 = 删除整块，回到没有包络的形态。
#[test]
fn writing_an_empty_envelope_removes_the_block() {
    let points = [EnvelopePoint::new(0.0, 1.0)];
    let with = rewrite_take_pitch(&chunk(), TAKE, &points).unwrap();
    let without = rewrite_take_pitch(&with, TAKE, &[]).unwrap();
    assert!(!without.contains("PITCHENV"));
    assert!(!read_take_pitch(&without, TAKE).unwrap().present);
}

/// 【u 域不含源起点/倒放镜像】源起点 30 s、带倒放位的 take：写进去的 PT
/// 必须原样是 0 / 1。补一个 SOFFS 或镜像一次，整条曲线就整体平移 ——
/// 真机实测确认。
#[test]
fn the_envelope_is_written_in_playback_time_without_the_source_offset() {
    let shifted = format!(
            "<ITEM\nPOSITION 0\nLENGTH 1\nSOFFS 30\nGUID {TAKE}\n<SOURCE SECTION\nLENGTH 1\nMODE 3\nSTARTPOS 0\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n>\n"
        );
    let points = [EnvelopePoint::new(0.0, 0.0), EnvelopePoint::new(1.0, 2.0)];
    let text = rewrite_take_pitch(&shifted, TAKE, &points).unwrap();
    assert!(
        text.contains("PT 0.00000000000000000 0.00000000000000000 0"),
        "{text}"
    );
    assert!(
        text.contains("PT 1.00000000000000000 2.00000000000000000 0"),
        "{text}"
    );
    assert!(!text.contains("PT 30"), "源起点不得进入包络坐标：{text}");
    assert!(text.contains("SOFFS 30"), "源起点必须逐字保留：{text}");
    assert_eq!(read_take_pitch(&text, TAKE).unwrap().points, points);
}

/// **多 take item：只改 GUID 匹配的那一条，兄弟 take 的包络一字不动。**
///
/// 【为什么这条是本轮的核心回归】take FX 最常挂的正是多 take item 的某一条。
/// 此前整条路径直接返回 "the host item has more than one take"，用户看到的是
/// "转换成功、音高没变"（或干脆报错）。
#[test]
fn a_multi_take_item_rewrites_only_the_take_with_the_matching_guid() {
    let points = [EnvelopePoint::new(0.0, 0.0), EnvelopePoint::new(1.0, 12.0)];
    let text = rewrite_take_pitch(&multi_take_chunk(), TAKE, &points).unwrap();
    // 本 take 的包络写进去了。
    assert_eq!(read_take_pitch(&text, TAKE).unwrap().points, points);
    // 兄弟 take 的包络原样保留（PT 0 5 0 仍在，且仍属于它自己）。
    let sibling = read_take_pitch(&text, SIBLING).unwrap();
    assert!(sibling.present);
    assert_eq!(sibling.points, [EnvelopePoint::new(0.0, 5.0)]);
    // 源文件与 SOFFS 都没有被换位。
    assert!(text.contains("FILE \"a.wav\""));
    assert!(text.contains("FILE \"b.wav\""));
    assert!(text.contains("SOFFS 3"));
    // 本 take 的包络插在它自己的 SOURCE 之后，而不是兄弟 take 的 SOURCE 之后。
    let inserted = text.find("PT 1.00000000000000000").unwrap();
    let sibling_source = text.find("FILE \"b.wav\"").unwrap();
    assert!(inserted < sibling_source, "{text}");
}

/// 身份不符 / 非有限值都必须拒绝。
#[test]
fn refuses_identity_mismatch_and_nonfinite_points() {
    let points = [EnvelopePoint::new(0.0, 1.0)];
    assert!(
        rewrite_take_pitch(&chunk(), "{EEEEEEEE-1111-2222-3333-444444444444}", &points).is_err()
    );
    assert!(rewrite_take_pitch(&chunk(), TAKE, &[EnvelopePoint::new(f64::NAN, 1.0)]).is_err());
}
