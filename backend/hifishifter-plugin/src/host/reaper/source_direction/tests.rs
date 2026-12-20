use super::*;

const TAKE: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";

fn chunk() -> String {
    format!(
            "<ITEM\nPOSITION 2.0\nLENGTH 4.0\nSEL 1\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 1.5\nPLAYRATE 1 1 0\nGUID {TAKE}\n\
             <SOURCE WAVE\nFILE \"C:/audio/take.wav\"\nGUID {{CCCCCCCC-1111-2222-3333-444444444444}}\n>\n>\n"
        )
}

/// 倒放：只换上 SECTION 头与 SOFFS，别的行逐字节不变。
#[test]
fn reversing_wraps_the_source_and_rewrites_only_soffs() {
    let rewrite = rewrite_take_direction(&chunk(), TAKE, &DirectionEdit::reversed(2.5, 0.0))
        .expect("reverse write");
    assert!(rewrite.contains("<SOURCE SECTION\n"));
    assert!(rewrite.contains("LENGTH 2.50000000000000000\n"));
    assert!(rewrite.contains("MODE 3\n"));
    assert!(rewrite.contains("STARTPOS 0.00000000000000000\n"));
    assert!(rewrite.contains("SOFFS 0.00000000000000000\n"));
    // 源本身仍然是那一条，文件路径与 GUID 原样保留。
    assert!(rewrite.contains("<SOURCE WAVE"));
    assert!(rewrite.contains("C:/audio/take.wav"));
    assert!(rewrite.contains("POSITION 2.0"));
    assert!(rewrite.contains("PLAYRATE 1 1 0"));
}

/// 取消倒放：拆掉 SECTION，SOFFS 回到正向起点；重复调用幂等。
#[test]
fn un_reversing_unwraps_the_section_idempotently() {
    let reversed =
        rewrite_take_direction(&chunk(), TAKE, &DirectionEdit::reversed(2.5, 0.0)).unwrap();
    let forward = rewrite_take_direction(&reversed, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert!(!forward.contains("SOURCE SECTION"));
    assert!(forward.contains("SOFFS 1.50000000000000000"));
    assert!(forward.contains("<SOURCE WAVE"));
    let again = rewrite_take_direction(&forward, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert_eq!(again, forward);
}

/// 兄弟 take（多 take item）：本 take 在前，另一条在后。
fn multi_take_chunk() -> String {
    format!(
        "<ITEM\nPOSITION 2.0\nLENGTH 4.0\nIGUID {{BBBBBBBB-1111-2222-3333-444444444444}}\n\
             SOFFS 1.5\nGUID {TAKE}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n\
             TAKE\nGUID {{DDDDDDDD-1111-2222-3333-444444444444}}\nSOFFS 0.25\n\
             <SOURCE WAVE\nFILE \"b.wav\"\n>\n>\n"
    )
}

/// **多 take item：只改 GUID 匹配的那一条的 SOURCE 与 SOFFS。**
///
/// 【为什么这条是本轮的核心回归】take FX 可以挂在**非 active** 的 take 上，而那种
/// item 天生就是多 take。此前整条路径直接拒绝（"reversing is only supported for
/// single-take items"），用户看到的是"倒放点了没反应"。
#[test]
fn a_multi_take_item_reverses_only_the_take_with_the_matching_guid() {
    let rewrite = rewrite_take_direction(
        &multi_take_chunk(),
        TAKE,
        &DirectionEdit::reversed(2.5, 0.0),
    )
    .expect("reverse write");
    assert!(rewrite.contains("<SOURCE SECTION\n"));
    assert!(rewrite.contains("MODE 3\n"));
    // 兄弟 take 的源、它的 SOFFS 与它自己的块全部原样保留。
    assert!(rewrite.contains("SOFFS 0.25\n"), "{rewrite}");
    assert!(rewrite.contains("FILE \"b.wav\""));
    // 只有一个 SECTION（只包了本 take 的源）。
    assert_eq!(rewrite.matches("<SOURCE SECTION").count(), 1);
    // 取消倒放回到原文（幂等往返）。
    let forward = rewrite_take_direction(&rewrite, TAKE, &DirectionEdit::forward(1.5)).unwrap();
    assert!(!forward.contains("SOURCE SECTION"));
    assert!(forward.contains("SOFFS 1.50000000000000000\n"));
}

/// 身份不符、非有限值、坏结构都必须拒绝 —— 宁可"没改"。
#[test]
fn refuses_identity_mismatch_and_malformed_state() {
    for (label, chunk, guid, edit) in [
        (
            "identity",
            chunk(),
            "{EEEEEEEE-1111-2222-3333-444444444444}",
            DirectionEdit::reversed(1.0, 0.0),
        ),
        ("nan", chunk(), TAKE, DirectionEdit::forward(f64::NAN)),
        (
            "bad-section",
            chunk(),
            TAKE,
            DirectionEdit::reversed(0.0, 0.0),
        ),
        (
            "truncated",
            "<ITEM\nPOSITION 0\n".to_string(),
            TAKE,
            DirectionEdit::forward(0.0),
        ),
    ] {
        assert!(
            rewrite_take_direction(&chunk, guid, &edit).is_err(),
            "{label} 必须被拒绝"
        );
    }
}
