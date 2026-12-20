use super::*;

const TAKE_A: &str = "{AAAAAAAA-1111-2222-3333-444444444444}";
const TAKE_B: &str = "{BBBBBBBB-1111-2222-3333-444444444444}";

fn single() -> Vec<&'static str> {
    vec![
        "<ITEM",
        "POSITION 0",
        "LENGTH 1",
        "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
        "<SOURCE WAVE",
        "FILE \"a.wav\"",
        ">",
        ">",
    ]
}

fn multi() -> Vec<&'static str> {
    vec![
        "<ITEM",
        "POSITION 0",
        "LENGTH 1",
        "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
        "<SOURCE WAVE",
        "FILE \"a.wav\"",
        ">",
        "<PITCHENV",
        "PT 0 1 0",
        ">",
        "TAKE",
        "GUID {BBBBBBBB-1111-2222-3333-444444444444}",
        "SOFFS 2",
        "<SOURCE WAVE",
        "FILE \"b.wav\"",
        ">",
        ">",
    ]
}

/// 单 take：整份 ITEM 就是一个字段区，`TAKE` 标记不参与。
#[test]
fn a_single_take_item_is_one_section() {
    let lines = single();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 1);
    assert_eq!(sections[0].start, 1);
    assert_eq!(field(&lines, &sections[0], "GUID"), Some(3));
    assert_eq!(
        block(&lines, &sections[0], "SOURCE").map(|b| b.start),
        Some(4)
    );
}

/// 多 take：每个 `TAKE` 标记切一刀，字段与块各自归位。
#[test]
fn a_multi_take_item_splits_on_the_take_marker() {
    let lines = multi();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 2);
    let first = section_with_guid(&lines, TAKE_A).unwrap();
    let second = section_with_guid(&lines, TAKE_B).unwrap();
    assert_eq!(first, sections[0]);
    assert_eq!(second, sections[1]);
    // 第二条 take 的 SOFFS 与 SOURCE 只在它自己的字段区里。
    assert_eq!(field(&lines, &second, "SOFFS"), Some(12));
    assert_eq!(block(&lines, &second, "SOURCE").map(|b| b.start), Some(13));
    assert!(field(&lines, &first, "SOFFS").is_none());
    // 第一条 take 的包络不会被认成第二条的。
    assert!(block(&lines, &first, "PITCHENV").is_some());
    assert!(block(&lines, &second, "PITCHENV").is_none());
}

/// 找不到 / 重复的 GUID 都必须报错，绝不退回"第一个"。
#[test]
fn an_unknown_or_duplicated_identity_is_refused() {
    let lines = multi();
    assert!(section_with_guid(&lines, "{CCCCCCCC-1111-2222-3333-444444444444}").is_err());
    assert!(section_with_guid(&lines, "").is_err());
    let mut duplicated = multi();
    duplicated[11] = "GUID {AAAAAAAA-1111-2222-3333-444444444444}";
    assert!(section_with_guid(&duplicated, TAKE_A).is_err());
}

const TAKE_C: &str = "{CCCCCCCC-1111-2222-3333-444444444444}";

/// 三条 take、标记写法各不相同的一份 chunk（宿主就这四种写法）。
fn marked(markers: [&str; 3], guids: [&str; 3]) -> String {
    let mut text = String::from(
        "<ITEM
POSITION 0
LENGTH 1
",
    );
    for (marker, guid) in markers.iter().zip(guids) {
        if !marker.is_empty() {
            text.push_str(marker);
            text.push('\n');
        }
        text.push_str("NAME take\n");
        text.push_str(&format!("GUID {guid}\n"));
        text.push_str("<SOURCE WAVE\nFILE \"a.wav\"\n>\n");
    }
    text.push_str(">\n");
    text
}

/// **四种 take 标记都得分节。**
///
/// 【为什么这条是"这条 take 不在 item 里"的回归】只认裸 `TAKE` 时，活跃那条 take 的标记
/// （`TAKE SEL`）被当成普通字段，它的字段区并进前一条 take —— 于是被绑定的 take 认到的
/// 是上一条的 `GUID`，写回直接报"宿主 item 里没有这条 take"，而用户明明看得见它。
#[test]
fn every_take_marker_variant_splits_the_sections() {
    let text = marked(["TAKE", "TAKE SEL", "TAKE NULL"], [TAKE_A, TAKE_B, TAKE_C]);
    let lines: Vec<&str> = text.lines().collect();
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 3, "三种标记各切出一条 take");
    for guid in [TAKE_A, TAKE_B, TAKE_C] {
        let section = section_with_guid(&lines, guid).unwrap();
        let guid_line = field(&lines, &section, "GUID").unwrap();
        assert_eq!(lines[guid_line].split_whitespace().nth(1), Some(guid));
        // 每条 take 的 SOURCE 只在自己的字段区里。
        assert!(block(&lines, &section, "SOURCE").is_some(), "{guid}");
    }
    // 字段区互不重叠。
    assert!(sections.windows(2).all(|pair| pair[0].end <= pair[1].start));
}

/// `TAKECOLOR` / `TAKEFX_NCH` / `TAKE_FX_HAVE_NEW_PDC_AUTOMATION_BEHAVIOR` 这类字段
/// 虽然以 `TAKE` 开头，但不是整词 `TAKE` —— 它们不得切出一条新 take。
#[test]
fn take_prefixed_fields_are_not_markers() {
    let text = "<ITEM\nPOSITION 0\nTAKE_FX_HAVE_NEW_PDC_AUTOMATION_BEHAVIOR 1\nTAKECOLOR 255 1\nTAKEFX_NCH 2\nGUID {AAAAAAAA-1111-2222-3333-444444444444}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n>\n";
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(sections(&lines).unwrap().len(), 1);
    assert!(section_with_guid(&lines, TAKE_A).is_ok());
}

/// **一行自带闭合符的叶子块既不开也不关。**
///
/// 【为什么值得单测】把它当"开"会让栈在文件末尾多出一层 ⇒ 整份 chunk 被判成"不完整"
/// ⇒ 一个本来完好的 item 从此写不进去（音高转换/倒放全线失败）。RPPXML 的确允许这种写法。
#[test]
fn a_self_closing_line_keeps_the_item_complete() {
    let lines = vec![
            "<ITEM",
            "POSITION 0",
            "GUID {AAAAAAAA-1111-2222-3333-444444444444}",
            "<SOURCE WAVE",
            "FILE \"a.wav\"",
            ">",
            "<TAKEFX",
            "<VST \"VST3: HiFiShifter\" HiFiShifter.vst3 0 \"\" 12345{ABCD} com.hifishifter.ara.archive>",
            ">",
            ">",
        ];
    let sections = sections(&lines).unwrap();
    assert_eq!(sections.len(), 1);
    assert!(is_complete_item_state(&lines.join("\n")));
    assert!(block(&lines, &sections[0], "TAKEFX").is_some());
    // 自闭合行不影响同层字段的定位。
    assert_eq!(field(&lines, &sections[0], "GUID"), Some(2));
}

/// **半份 chunk 必须被判成"不完整"**：读侧据此扩容重试，而不是把宿主的好数据当坏数据。
#[test]
fn a_truncated_item_state_is_not_complete() {
    let truncated = "<ITEM\nPOSITION 0\nGUID {AAAAAAAA-1111-2222-3333-444444444444}\n<SOURCE WAVE\nFILE \"a.wav\"\n>\n";
    assert!(!is_complete_item_state(truncated));
    assert!(sections(&truncated.lines().collect::<Vec<_>>()).is_err());
    // 完整的那份是完整的。
    assert!(is_complete_item_state(&single().join("\n")));
    // ITEM 之后还有内容 ⇒ 不是一份 chunk。
    let trailing = format!("{}\n>", single().join("\n"));
    assert!(!is_complete_item_state(&trailing));
    // 没有 take 身份的 item 仍然是一份**完整**的 chunk：剪贴板复制不关心 take，
    // 判据服务的是"读没读完"，不是"能不能写包络"。
    assert!(is_complete_item_state("<ITEM\nPOSITION 0\nIGUID {A}\n>\n"));
}

/// 结构坏了就报错（截断 / 未闭合 / 没有 ITEM）。
#[test]
fn malformed_state_is_refused() {
    assert!(sections(&["<ITEM", "POSITION 0"]).is_err());
    assert!(sections(&["POSITION 0", ">"]).is_err());
    assert!(sections(&["<ITEM", "<ITEM", ">", ">"]).is_err());
    assert!(check_budget("").is_err());
}
