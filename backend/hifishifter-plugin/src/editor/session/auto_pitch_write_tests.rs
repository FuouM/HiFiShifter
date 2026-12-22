//! Regression tests of auto pitch write-back (quiet-window merge + batch cap).

use super::*;
use hifishifter_plugin_core::sync;

/// Set up a session with a unique host take and no static pitch on the take. Rendering is
/// pinned to a terminal error: the injected original line is fake and a real render would
/// recompute it from the (empty) clip cache and erase the injected 60.
fn bind_take_host(
    owner: &Arc<crate::render::extension::ExtensionOwner>,
) -> &'static crate::host::reaper::MockHost {
    // Initialize the settings store before the case flips the process-level switch: its first
    // read applies the disk default and would overwrite a true value set earlier.
    let _ = crate::settings_store::settings();
    let host = crate::host::reaper::MockHost::new();
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_POSITION", 0.);
    // Must equal the real material length (4 samples): `host_edit_target` aligns item geometry
    // with ARA content and otherwise reports "no uniquely bound take".
    host.set_value("D_LENGTH", 4. / 44100.);
    host.set_value("D_PLAYRATE", 1.);
    host.set_value("D_PITCH", 0.);
    unsafe {
        owner.bind_host_adapter(host.context());
    }
    owner.refresh_host_transport();
    host
}

/// Turn the fixture clip into a distinguishable window (0 s start, 40 ms long); (clip, root).
fn eight_frame_clip(editor: &EditorSession) -> (String, String) {
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let clip_id = timeline.clips[0].id.clone();
    let track_id = timeline.clips[0].track_id.clone();
    let clip = timeline
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .unwrap();
    clip.start_sec = 0.0;
    clip.length_sec = 0.04;
    let root = timeline.resolve_root_track_id(&track_id).unwrap();
    timeline.ensure_params_for_root(&root);
    (clip_id, root)
}

/// Feed the root track an **original line** (analysis result) so the export side can compute
/// non-zero offsets (the fixture has no analysis cache, and an all-zero line means "no pitch"
/// and an empty envelope). Feed it every round: `install_document_params` replaces the whole
/// parameter entry at the end of each authority write.
fn feed_original_pitch(editor: &EditorSession, root: &str, semitones: f32) {
    let mut timeline = editor
        .timeline
        .lock_or_recover_ranked(sync::LockRank::Timeline);
    let frames = (timeline.project_sec.max(0.0) * 1000.0 / timeline.frame_period_ms().max(0.1))
        .ceil() as usize;
    let params = timeline.params_by_root_track.get_mut(root).unwrap();
    params.pitch_orig = vec![60.0; frames.max(8)];
    params.pending_pitch_offset = None;
    let _ = semitones;
}

/// Run "edit, stop, service" until an envelope really appears on the host (at most three
/// times). Retrying avoids betting on thread timing: the actor reinstalls parameter entries
/// every 100 ms and may wipe the fed original line between "feed" and "service".
fn settle_until_written(
    editor: &EditorSession,
    root: &str,
    host: &crate::host::reaper::MockHost,
    values: &[f32; 8],
) -> bool {
    for _ in 0..3 {
        editor
            .write_authority_frames(root, "pitch", 0, values, None, true)
            .expect("插件宿主必须应答权威写口")
            .expect("权威写入必须成功");
        feed_original_pitch(editor, root, 3.0);
        editor.auto_pitch_write.lock_or_recover().due = Some(Instant::now());
        editor.service_auto_pitch_write();
        if host.item_state_chunk.borrow().contains("<PITCHENV") {
            return true;
        }
    }
    false
}

fn count(calls: &[String], name: &str) -> usize {
    calls.iter().filter(|call| call.as_str() == name).count()
}

/// **End to end: a quiesced pitch edit writes the envelope into the host.** Guards against the
/// chain not connecting ("switch on, nothing happens").
#[test]
fn a_settled_pitch_edit_writes_the_take_envelope() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    assert!(
        owner.effective_host_capabilities().take_pitch_bridge,
        "假宿主必须声明 take 音高桥能力，否则服务在能力门禁处直接返回"
    );
    let (_clip_id, root) = eight_frame_clip(&editor);
    // Set the switch after session creation: `new_with` lazily loads `settings_store` and
    // re-applies the disk value (default off).
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    // Quiet window elapsed (the test moves the due time into the past).
    assert!(
        settle_until_written(&editor, &root, host, &[3.0_f32; 8]),
        "宿主的 take 上必须出现音高包络：{}",
        host.item_state_chunk.borrow()
    );
    let chunk = host.item_state_chunk.borrow().clone();
    assert!(chunk.contains("PT "), "包络里必须至少有断点：{chunk}");
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(0.),
        "写完后 Item 音高偏移必须归零（包络是 REAPER 侧唯一来源）"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **An unchanged line does not touch the host (not even a chunk read).** The fingerprint
/// criterion must run before issuing commands.
#[test]
fn a_settle_without_a_real_change_does_not_touch_the_host() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    *editor.error.lock_or_recover() = Some("fixture: rendering disabled".into());
    std::thread::sleep(Duration::from_millis(300));
    let (_clip_id, root) = eight_frame_clip(&editor);
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    assert!(
        settle_until_written(&editor, &root, host, &[3.0_f32; 8]),
        "宿主的 take 上必须出现音高包络：{}",
        host.item_state_chunk.borrow()
    );
    let after_first = count(&host.calls(), "get-item-state");

    // Write the same value again (common: the last frame before lifting is committed twice).
    editor
        .write_authority_frames(&root, "pitch", 0, &[3.0_f32; 8], None, false)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    // The authority write reinstalls the entry (no original line in the fixture view): refill it
    // so this round differs from the last only by "the line is unchanged".
    feed_original_pitch(&editor, &root, 3.0);
    editor.auto_pitch_write.lock_or_recover().due = Some(Instant::now());
    editor.service_auto_pitch_write();

    assert_eq!(
        count(&host.calls(), "get-item-state"),
        after_first,
        "包络没变时不得再读一次宿主的 chunk（判据在发命令之前）"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **One gesture writes once**: per-frame strokes all fall into one quiet window.
#[test]
fn a_drag_inside_one_quiet_window_writes_once() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    *editor.error.lock_or_recover() = Some("fixture: rendering disabled".into());
    std::thread::sleep(Duration::from_millis(300));
    let (_clip_id, root) = eight_frame_clip(&editor);
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    for value in [1.0_f32, 2.0, 3.0, 4.0] {
        editor
            .write_authority_frames(&root, "pitch", 0, &[value; 8], None, false)
            .expect("插件宿主必须应答权威写口")
            .expect("权威写入必须成功");
    }
    assert!(
        settle_until_written(&editor, &root, host, &[4.0_f32; 8]),
        "宿主的 take 上必须出现音高包络：{}",
        host.item_state_chunk.borrow()
    );

    assert_eq!(
        count(&host.calls(), "set-item-state"),
        1,
        "四笔编辑落在同一个静默窗里，宿主只该被写一次：{:?}",
        host.calls()
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **A slice must be small enough that the actor can do other work right after.**
/// `AUTO_PITCH_WRITE_BATCH` was once 64 and held the actor for 4.3 s; this pins the cap.
#[test]
#[allow(clippy::assertions_on_constants)]
fn the_auto_write_slice_stays_small_enough_to_keep_the_actor_responsive() {
    assert!(
        AUTO_PITCH_WRITE_BATCH <= 8,
        "单轮条数必须足够小：每多一条就多一轮宿主回调，而 actor 在此期间不能服务渲染"
    );
    assert!(
        AUTO_PITCH_WRITE_SLICE_GAP >= Duration::from_millis(20),
        "两片之间必须留出让路间隔，否则 8 条一片只是把同一次阻塞切成 8 段"
    );
}

/// **Non-pitch parameters do not arm auto write** (a volume tweak would rewrite the pitch
/// envelope and leave an undo point).
#[test]
fn a_non_pitch_edit_does_not_arm_the_auto_write() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let _host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (_clip_id, root) = eight_frame_clip(&editor);
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    editor
        .write_authority_frames(&root, "tension", 0, &[0.5_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");

    assert!(
        editor.auto_pitch_write.lock_or_recover().due.is_none(),
        "非音高参数不得武装自动写入"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **With the switch off the host is not touched at all** (the feature rewrites user project
/// data and defaults to off).
#[test]
fn the_option_being_off_keeps_the_host_untouched() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    assert!(
        !hifishifter_kernel::config::UiSettings::default().reaper_auto_take_pitch_write,
        "这个开关必须默认关闭：它会在用户没点任何东西的时候改写宿主工程"
    );
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    *editor.error.lock_or_recover() = Some("fixture: rendering disabled".into());
    std::thread::sleep(Duration::from_millis(300));
    let (_clip_id, root) = eight_frame_clip(&editor);
    let before = host.item_state_chunk.borrow().clone();

    editor
        .write_authority_frames(&root, "pitch", 0, &[3.0_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    editor.service_auto_pitch_write();

    assert_eq!(
        host.item_state_chunk.borrow().clone(),
        before,
        "开关关着时不得改写宿主 take"
    );
    assert_eq!(count(&host.calls(), "set-item-state"), 0);
    drop(model);
    editor.close();
}

/// **Auto mode never deletes an existing envelope**: an empty point set would write an empty
/// envelope, which deletes the whole `<PITCHENV>` (data loss). Manual mode may; auto may not.
#[test]
fn a_settle_never_deletes_an_existing_take_envelope() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    // The host take already has an envelope (drawn by the user in REAPER).
    let chunk = "<ITEM\nPOSITION 0\nLENGTH 0.00009070294784580499\nSEL 1\n\
                 IGUID {11111111-1111-1111-1111-111111111111}\n\
                 SOFFS 0\nPLAYRATE 1 1 0\nGUID {22222222-2222-2222-2222-222222222222}\n\
                 <SOURCE WAVE\nFILE \"ara://source\"\n>\n\
                 <PITCHENV\nACT 1 -1\nVIS 1 1 1\nLANEHEIGHT 0 0\nARM 0\n\
                 DEFSHAPE 0 12 -1\nPT 0.00000000000000000 4.00000000000000000 0\n>\n>\n";
    host.enable_item_state(chunk);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    let (_clip_id, root) = eight_frame_clip(&editor);
    // Do not feed pending offsets: the fixture has no analysis, so the point set is empty.
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    editor
        .write_authority_frames(&root, "pitch", 0, &[3.0_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    editor.auto_pitch_write.lock_or_recover().due = Some(Instant::now());
    editor.service_auto_pitch_write();

    assert_eq!(
        *host.item_state_chunk.borrow(),
        chunk,
        "自动档不得删掉用户在 REAPER 里画好的包络"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **Clips whose take has its own `D_PITCH` are not taken over**: manual conversion zeroes it
/// (a user action), auto write must not silently erase the user's item pitch offset.
#[test]
fn a_take_with_its_own_pitch_offset_is_left_alone() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    host.set_value("D_PITCH", 3.);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    *editor.error.lock_or_recover() = Some("fixture: rendering disabled".into());
    std::thread::sleep(Duration::from_millis(300));
    let (_clip_id, root) = eight_frame_clip(&editor);
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);
    let before = host.item_state_chunk.borrow().clone();

    editor
        .write_authority_frames(&root, "pitch", 0, &[3.0_f32; 8], None, true)
        .expect("插件宿主必须应答权威写口")
        .expect("权威写入必须成功");
    // Feed the original line after the authority write, or the `D_PITCH` block is not proven.
    feed_original_pitch(&editor, &root, 3.0);
    editor.auto_pitch_write.lock_or_recover().due = Some(Instant::now());
    editor.service_auto_pitch_write();

    assert_eq!(
        host.item_state_chunk.borrow().clone(),
        before,
        "自带 D_PITCH 的 take 不得被自动接管（那会把那个偏移抹掉）"
    );
    assert_eq!(
        host.item_value("D_PITCH"),
        Some(3.),
        "被跳过的片段连 D_PITCH 都不该被归零"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **The auto-written envelope is textually identical to a manual one**: write automatically,
/// record the text, restore the chunk, run the manual command; the two must match exactly.
#[test]
fn the_automatic_write_matches_the_manual_command_byte_for_byte() {
    let _serial = hifishifter_kernel::config::channel_policy_test_guard();
    let (model, owner, _identity) = crate::test_support::fixture();
    let host = bind_take_host(&owner);
    let editor = owner.editor_session().unwrap();
    editor.ensure_loaded(false).unwrap();
    *editor.error.lock_or_recover() = Some("fixture: rendering disabled".into());
    std::thread::sleep(Duration::from_millis(300));
    let (clip_id, root) = eight_frame_clip(&editor);
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(true);

    assert!(
        settle_until_written(&editor, &root, host, &[3.0_f32; 8]),
        "宿主的 take 上必须出现音高包络：{}",
        host.item_state_chunk.borrow()
    );
    let automatic = host.item_state_chunk.borrow().clone();

    // Restore the host, then run the manual command on the same line.
    host.enable_item_state(&host.single_take_chunk());
    host.set_value("D_PITCH", 0.);
    super::super::commands::export_host_take_pitch(&editor, &json!({ "clipIds": [clip_id] }))
        .unwrap();

    assert_eq!(
        host.item_state_chunk.borrow().clone(),
        automatic,
        "自动档与手动命令必须写出逐字相同的 take 状态"
    );
    hifishifter_kernel::config::set_reaper_auto_take_pitch_write(false);
    drop(model);
    editor.close();
}

/// **Regression: a changed presentation revision alone must re-project** (a pasted clip's
/// assembly publish leaves host geometry unchanged). Pins: the projection really runs, and
/// both readings are remembered afterwards so one generation is not re-projected every round.
#[test]
fn a_presentation_only_change_is_projected_without_a_geometry_change() {
    let (model, owner, _identity) = crate::test_support::fixture();
    let document = model.session();
    let editor = owner.editor_session().unwrap();
    crate::editor::session::tests::wait_for_source_files(&editor);
    editor.ensure_loaded(true).unwrap();
    let geometry = document.ui_geometry_revision.load(Ordering::Acquire);
    // Advance only the editor-visible content; geometry stays untouched.
    document.note_presentation_changed();
    let presentation = document.presentation_revision.load(Ordering::Acquire);
    editor.refresh_ui_geometry(&document, false);
    assert_eq!(
        document.ui_geometry_revision.load(Ordering::Acquire),
        geometry,
        "夹具前提：这一轮没有几何变化"
    );
    assert_eq!(
        editor.ui_geometry_version.load(Ordering::Acquire),
        geometry,
        "夹具前提：投影必须真的成功（失败时两个读数都不推进，留给下一轮）"
    );
    assert_eq!(
        editor.ui_presentation_version.load(Ordering::Acquire),
        presentation,
        "只推进呈现代次也必须重新投影，否则新粘贴的 Clip 永远等不到源"
    );
    document.close();
    drop(model);
    editor.close();
}
