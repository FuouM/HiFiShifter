/**
 * The typed IPC command registry: every command the frontend may send, with its
 * positional → named argument mapping.
 *
 * Why one table: this is the API a backend implements. Tauri and the plugin bridge
 * take named arguments; call sites pass positional ones. The table replaces the
 * old `buildTauriArgs` switch plus the `NO_ARG_COMMANDS` allow-list, so a command
 * is registered in exactly one place and `CommandName` is derived from it:
 * a misspelled command name at a call site, or a mock handler for an unregistered
 * command, fails typecheck.
 *
 * Wiring discipline (unchanged): a command that takes arguments must have a
 * builder here, or `buildTauriArgs` returns `__unwired` and `invoke` throws. This
 * has caused "optimistic update applied, backend call never arrived" splits three
 * times (the take command family, `set_clip_take_reversed`,
 * `set_clip_take_channel_mode`). `invoke.wiring.test.ts` scans every call site,
 * and `scripts/checks/check-command-{gating,args}.py` read this file.
 *
 * Source format the gates parse: one entry per line start, `    name: builder,`
 * at four spaces; a shared builder is a `const xxxArgs: ArgBuilder = ...;` above
 * the table.
 */

/** Named arguments as Tauri / the plugin bridge receive them. */
export type NamedArgs = Record<string, unknown>;

/** `undefined` = call with no argument object; `__unwired` = not in the registry. */
export type BuildArgsResult = NamedArgs | undefined | { __unwired: true };

/** Maps a call site's positional arguments to the backend's named arguments. */
export type ArgBuilder = (args: readonly unknown[]) => NamedArgs | undefined;

/** Builder for commands that take no arguments (sent with an empty object). */
const noArgs: ArgBuilder = () => ({});

// 两条都仅走 PluginHost 桥（后者还携带 File 附件，根本无法进 Tauri
// IPC；后端分别在 protocol::PAGE_HEAP / client.rs 的
// Some("import_native_audio_file") 与平台改写器处理）：载荷本身就是
// 命名参数对象，原样透传。运行时不会经 buildTauriArgs，登记是为
// 布线门禁的穷举契约服务 —— 调用点扫描现已覆盖 `?.invoke(` /
// 跨行 `.invoke(`，这几处（含 plugin_ready）此前全部漏扫。
const pluginHeapArgs: ArgBuilder = (args) => ({ ...((args[0] ?? {}) as Record<string, unknown>) });

const analyzeClipFormantsArgs: ArgBuilder = (args) => ({ clipId: args[0] });

const setParamBlockEditsArgs: ArgBuilder = (args) => args[0] as Record<string, unknown>;

// `tolerant` 只给"批量作用域"用（见 `useHostPitchBridge`）：单条片段走
// 时间轴右键时，映射不到宿主 take 必须**报错**而不是静默跳过 —— 用户点的是
// 那一条，跳过它等于什么都没发生。
const importHostTakePitchArgs: ArgBuilder = (args) =>
    args[1] === undefined
        ? { clipIds: args[0] }
        : {
              clipIds: args[0],
              tolerant: (args[1] as { tolerant?: boolean }).tolerant === true,
          };

const hasTimelineClipboardArgs: ArgBuilder = () => ({});

const getRootMixWaveformPeaksSegmentArgs: ArgBuilder = (args) => ({
    trackId: args[0],
    startSec: args[1],
    durationSec: args[2],
    columns: args[3],
});

// 整个请求体原样透传：`init`（第一笔内容）是一个可选的结构，逐字段
// 拆开只会让"新增一个字段"变成"两个文件各改一处、漏一处静默丢数据"。
const createMidiClipArgs: ArgBuilder = (args) => args[0] as NamedArgs;

// 前端偏好（原 localStorage 的 `hifishifter.*` 键）：与 `save_ui_settings`
// 同形，位置参数已经是一个对象。
const uiKvPutArgs: ArgBuilder = (args) => args[0] as Record<string, unknown>;

const getRenderCacheStatsArgs: ArgBuilder = () => ({});

const notebookReadAssetArgs: ArgBuilder = (args) => ({ assetId: args[0] });

// 增益试听：调用点传的是单个命名参数对象（gestureId / seq / targets）。
const setGainPreviewArgs: ArgBuilder = (args) => ({
    ...((args[0] ?? {}) as Record<string, unknown>),
});

/** Copies only the listed fields that are present, so an omitted field stays "unchanged". */
function definedFields(patch: Record<string, unknown>, keys: readonly string[]): NamedArgs {
    const named: NamedArgs = {};
    for (const key of keys) if (patch[key] !== undefined) named[key] = patch[key];
    return named;
}

const COMMANDS = {
    set_transport: (args) => {
        const o: Record<string, unknown> = {};
        if (args[0] !== undefined) o.playheadSec = args[0];
        if (args[1] !== undefined) o.bpm = args[1];
        return o;
    },

    set_ui_locale: (args) => ({ locale: args[0] }),

    // 可选单参：不传目录时后端用默认根目录。不传就返回 undefined，让
    // Tauri 侧以"无命名参数"调用（与 `get_track_summary` 同一形态）。
    host_link_list: (args) => (args[0] === undefined ? undefined : { directory: args[0] }),

    host_link_open: (args) => ({ directory: args[0], force: args[1] ?? false }),

    host_link_refresh: (args) => ({ force: args[0] ?? false }),
    plugin_refresh: (args) => ({ force: args[0] ?? false }),
    plugin_heap: pluginHeapArgs,
    import_native_audio_file: pluginHeapArgs,
    emit_ui_event: (args) => ({ event: args[0], payload: args[1] }),

    import_audio_item: (args) => ({
        audioPath: args[0],
        ...(args[1] !== undefined ? { trackId: args[1] } : {}),
        ...(args[2] !== undefined ? { startSec: args[2] } : {}),
        ...(args[3] !== undefined ? { mediaAudioStreamIndex: args[3] } : {}),
    }),

    import_audio_bytes: (args) => ({
        fileName: args[0],
        base64Data: args[1],
        ...(args[2] !== undefined ? { trackId: args[2] } : {}),
        ...(args[3] !== undefined ? { startSec: args[3] } : {}),
    }),

    set_mcp_enabled: (args) => ({ enabled: args[0] }),
    plugin_mcp_set_permissions: (args) => ({ target_id: args[0], permissions: args[1] }),
    plugin_mcp_set_preferences: (args) => {
        const patch = (args[0] ?? {}) as Record<string, unknown>;
        return definedFields(patch, ["token_enabled"]);
    },
    set_mcp_permissions: (args) => {
        const patch = (args[0] ?? {}) as Record<string, unknown>;
        return definedFields(patch, ["editProject", "controlUi", "allowOverwrite", "fileRoots"]);
    },
    set_mcp_preferences: (args) => {
        const patch = (args[0] ?? {}) as Record<string, unknown>;
        const named = definedFields(patch, ["tokenEnabled", "startOnLaunch", "preferredPort"]);
        // 0 is the Tauri command's sentinel for "clear the preference" (a JSON null would be
        // indistinguishable from an omitted field).
        if (named.preferredPort === null) named.preferredPort = 0;
        return named;
    },
    acknowledge_mcp_view: (args) => ({ revision: args[0] }),
    reply_mcp_view: (args) => ({ requestId: args[0], result: args[1] }),

    add_track: (args) => ({
        name: args[0],
        parentTrackId: (args[1] ?? null) as unknown,
        index: args[2],
    }),

    remove_track: (args) => ({ trackId: args[0] }),

    duplicate_track: (args) => ({
        trackId: args[0],
        ...(args[1] !== undefined ? { parentTrackId: args[1] } : {}),
        ...(args[2] !== undefined ? { targetIndex: args[2] } : {}),
    }),

    move_track: (args) => ({
        trackId: args[0],
        targetIndex: args[1],
        parentTrackId: (args[2] ?? null) as unknown,
    }),

    set_track_state: (args) => ({
        trackId: args[0],
        muted: args[1],
        solo: args[2],
        volume: args[3],
        composeEnabled: args[4],
        pitchAnalysisAlgo: args[5],
        color: args[6],
        name: args[7],
        ...(args[8] !== undefined ? { previewGestureId: args[8] } : {}),
    }),

    select_track: (args) => ({ trackId: args[0] }),

    set_project_length: (args) => ({ projectSec: args[0] }),

    get_track_summary: (args) => (args[0] === undefined ? undefined : { trackId: args[0] }),

    add_clip: (args) => ({
        trackId: (args[0] ?? null) as unknown,
        name: args[1],
        startSec: args[2],
        lengthSec: args[3],
        sourcePath: args[4],
    }),

    create_clips_bulk: (args) => ({ payload: args[0] }),

    remove_clip: (args) => ({ clipId: args[0] }),

    remove_clips: (args) => ({ clipIds: args[0] }),

    // 两条移动命令都**不带**「锁定参数线」：那是用户偏好，由后端在决定曲线
    // 位置的地方现读设置（见 `api/timeline.ts` 的同一条注释）。
    move_clip: (args) => ({
        clipId: args[0],
        startSec: args[1],
        trackId: (args[2] ?? null) as unknown,
    }),

    move_clips: (args) => ({
        moves: args[0],
    }),

    get_clip_linked_params: (args) => ({ clipId: args[0] }),

    get_clip_pitch_data: (args) => ({ clipIds: args[0] }),
    analyze_clip_formants: analyzeClipFormantsArgs,
    get_clip_syllable_spans: analyzeClipFormantsArgs,

    // 批量音节分析：数组 = 一次 IPC 收下整批；字符串保留为单条兼容入口。
    analyze_clip_syllables: (args) =>
        Array.isArray(args[0]) ? { clipIds: args[0] } : { clipId: args[0] },

    cancel_clip_syllable_analysis: () => ({}),

    get_param_block_view: (args) => ({ rootTrackId: args[0] }),
    set_param_block_edits: setParamBlockEditsArgs,
    restore_game_param_blocks: setParamBlockEditsArgs,

    apply_clip_linked_params: (args) => ({
        clipId: args[0],
        linkedParams: args[1],
    }),

    set_clip_state: (args) => ({
        clipId: args[0],
        name: args[1],
        startSec: args[2],
        lengthSec: args[3],
        takeGain: args[4],
        muted: args[5],
        sourceStartSec: args[6],
        sourceEndSec: args[7],
        playbackRate: args[8],
        clipPlaybackRate: args[9],
        reversed: args[10],
        loopEnabled: args[11],
        snapOffsetSec: args[12],
        fadeInSec: args[13],
        fadeOutSec: args[14],
        fadeInShape: args[15],
        fadeOutShape: args[16],
        fadeInDir: args[17],
        fadeOutDir: args[18],
        autoFadeInSec: args[19],
        autoFadeOutSec: args[20],
        color: args[21],
        formantMorph: args[22],
        checkpoint: args[23],
        fadeInS: args[24],
        fadeOutS: args[25],
        // 追加在末尾（与后端命令签名同序），避免中间插入导致其后全部错位。
        ...(args[26] !== undefined ? { itemGain: args[26] } : {}),
    }),

    set_clips_state_bulk: (args) => ({
        updates: args[0],
        checkpoint: args[1],
        ...(args[2] !== undefined ? { previewGestureId: args[2] } : {}),
    }),

    set_clip_active_take: (args) => ({
        clipId: args[0],
        takeId: args[1],
        checkpoint: args[2],
    }),

    cycle_clip_takes: (args) => ({
        clipIds: args[0],
        direction: args[1],
        checkpoint: args[2],
    }),

    pack_clips_into_takes: (args) => ({
        clipIds: args[0],
        checkpoint: args[1],
    }),

    explode_clip_takes: (args) => ({
        clipId: args[0],
        checkpoint: args[1],
    }),

    duplicate_clip_take: (args) => ({
        clipId: args[0],
        takeId: args[1],
        checkpoint: args[2],
    }),

    remove_clip_take: (args) => ({
        clipId: args[0],
        takeId: args[1],
        checkpoint: args[2],
    }),

    rename_clip_take: (args) => ({
        clipId: args[0],
        takeId: args[1],
        name: args[2],
        checkpoint: args[3],
    }),

    set_clip_take_reversed: (args) => ({
        clipId: args[0],
        takeId: args[1],
        reversed: args[2],
        checkpoint: args[3],
    }),

    set_clip_take_channel_mode: (args) => ({
        clipId: args[0],
        takeId: args[1],
        channelMode: args[2],
        checkpoint: args[3],
    }),

    // 两个参数都可选：缺省 = 整个工程 + 实扫。用条件展开而不是直接传
    // undefined，与同文件的 import_audio_item 保持一致的显式风格。
    scan_and_convert_fake_stereo: (args) => ({
        ...(args[0] !== undefined ? { clipIds: args[0] } : {}),
        ...(args[1] !== undefined ? { dryRun: args[1] } : {}),
    }),

    add_clip_take_from_media: (args) => ({
        clipId: args[0],
        sourcePath: args[1],
        name: args[2],
        checkpoint: args[3],
    }),

    import_media_files_as_takes: (args) => ({
        paths: args[0],
        trackId: args[1],
        startSec: args[2],
    }),

    duplicate_clips_bulk: (args) => ({ payload: args[0] }),

    replace_clip_source: (args) => ({
        clipIds: args[0],
        newSourcePath: args[1],
        replaceSameSource: args[2],
    }),

    search_source_file_replacements: (args) => ({
        folderPath: args[0],
        clipIds: args[1],
        searchMode: args[2],
    }),

    split_clip: (args) => ({ clipId: args[0], splitSec: args[1] }),

    split_clips_at: (args) => ({ clipIds: args[0], splitSec: args[1] }),

    close_track_gaps: (args) => ({ trackId: args[0], fromSec: args[1] }),

    analyze_clip_silence: (args) => ({ clipIds: args[0], options: args[1] }),

    remove_clip_silence: (args) => ({ clipIds: args[0], options: args[1] }),

    glue_clips: (args) => ({ clipIds: args[0] }),

    group_clips: (args) => ({ clipIds: args[0] }),

    ungroup_clips: (args) => ({ clipIds: args[0] }),

    toggle_group_disabled: (args) => ({ groupId: args[0] }),

    convert_clips_to_pitch_reference: (args) => ({ clipIds: args[0] }),

    update_pitch_reference: (args) => ({ clipIds: args[0] }),
    import_host_take_pitch: importHostTakePitchArgs,
    export_host_take_pitch: importHostTakePitchArgs,

    select_clip: (args) => ({ clipId: args[0] }),

    load_model: (args) => ({ modelDir: args[0] }),

    process_audio: (args) => ({ audioPath: args[0] }),

    set_pitch_shift: (args) => ({ semitones: args[0] }),

    save_synthesized: (args) => ({ outputPath: args[0] }),

    save_separated: (args) => ({ outputDir: args[0] }),

    export_audio_advanced: (args) => ({ request: args[0] }),

    preview_export_audio_plan: (args) => ({ request: args[0] }),

    quick_export_selected_clips: (args) => ({ request: args[0] }),

    set_metronome: (args) => ({
        enabled: args[0],
        gain: args[1],
        mode: args[2],
        accent: args[3],
        sound: args[4],
    }),

    open_project: (args) => ({
        projectPath: args[0],
        ...(args[1] !== undefined ? { force: args[1] } : {}),
    }),

    run_timed_auto_backup: (args) => ({ pathTemplate: args[0] }),

    set_project_base_scale: (args) => ({ baseScale: args[0] }),

    set_project_custom_scale: (args) => ({ customScale: args[0] }),

    set_project_timeline_settings: (args) => ({
        beatsPerBar: args[0],
        timeSignatureDenominator: args[1],
        gridSize: args[2],
    }),

    set_project_stretch_settings: (args) => ({
        stretchAlgorithmOverride: args[0],
        hifiganMelStretchOverride: args[1],
    }),

    set_project_notes: (args) => ({ notesMarkdown: args[0] }),

    save_project: (args) => (args[0] === undefined ? undefined : { notesMarkdown: args[0] }),

    import_project: (args) => ({
        projectPath: args[0],
        ...(args[1] !== undefined ? { placeAtPlayhead: args[1] } : {}),
        ...(args[2] !== undefined ? { importTempoMap: args[2] } : {}),
    }),

    copy_timeline_clips: (args) => ({ clipIds: args[0] }),

    copy_timeline_tracks: (args) => ({ trackIds: args[0] }),

    paste_timeline_clipboard: (args) => (args[0] === undefined ? undefined : { mode: args[0] }),
    has_timeline_clipboard: hasTimelineClipboardArgs,
    clipboard_kind: hasTimelineClipboardArgs,
    has_reaper_clipboard: hasTimelineClipboardArgs,
    read_system_clipboard_object: hasTimelineClipboardArgs,

    // 纯文本剪贴板：位置参数 → Tauri 命名参数。
    write_clipboard_text: (args) => ({ text: args[0] }),

    write_system_clipboard_object: (args) => ({
        payload: args[0],
        ...(args[1] !== undefined ? { textSummary: args[1] } : {}),
    }),

    save_project_as: (args) => ({
        ...(args[0] !== undefined ? { notesMarkdown: args[0] } : {}),
        ...(args[1] !== undefined ? { format: args[1] } : {}),
    }),

    pick_project_save_path: (args) => ({
        ...(args[0] !== undefined ? { format: args[0] } : {}),
        ...(args[1] !== undefined ? { defaultName: args[1] } : {}),
    }),

    save_project_to_path: (args) => ({
        projectPath: args[0],
        ...(args[1] !== undefined ? { notesMarkdown: args[1] } : {}),
        ...(args[2] !== undefined ? { force: args[2] } : {}),
        ...(args[3] !== undefined ? { format: args[3] } : {}),
    }),

    import_vocalshifter_project: (args) => ({ vspPath: args[0] }),

    import_reaper_project: (args) => ({ rppPath: args[0] }),

    paste_vocalshifter_clipboard: (args) => ({
        ...(args[0] !== undefined ? { selectionRanges: args[0] } : {}),
        ...(args[1] !== undefined ? { activeParam: args[1] } : {}),
    }),

    paste_reaper_clipboard: (args) => ({
        ...(args[0] !== undefined ? { selectionStartFrame: args[0] } : {}),
        ...(args[1] !== undefined ? { selectionMaxFrames: args[1] } : {}),
    }),

    open_audio_dialog_for_source: (args) => ({ sourcePath: args[0], dialogTitle: args[1] }),

    save_output_to_location: (args) => ({ path: args[0] }),

    get_surface_insets: () => ({}),

    set_system_bars: (args) => ({ dark: args[0] === true }),

    pick_files_bytes: (args) => ({
        extensions: args[0] ?? [],
        multiple: args[1] === true,
        ...(args[2] !== undefined ? { maxBytes: args[2] } : {}),
    }),

    export_pitch_to_midi: (args) => ({ request: args[0] }),
    preview_pitch_midi_export: (args) => ({ request: args[0] }),

    get_waveform_mipmap_binary: (args) => ({ sourcePath: args[0], level: args[1] }),

    preload_waveform_mipmap: (args) => ({ sourcePath: args[0] }),

    // levels 缺省传 null = 后端编码全部三级（旧行为）；批量预载传 [2]。
    batch_get_waveform_mipmap: (args) => ({ sourcePaths: args[0], levels: args[1] ?? null }),
    get_root_mix_waveform_peaks_segment: getRootMixWaveformPeaksSegmentArgs,
    get_track_mix_waveform_peaks_segment: getRootMixWaveformPeaksSegmentArgs,

    convert_mix_param: (args) => ({
        trackId: args[0],
        from: args[1],
        ranges: args[2],
    }),

    get_param_frames: (args) => ({
        trackId: args[0],
        param: args[1],
        startFrame: args[2],
        frameCount: args[3],
        stride: args[4],
        binary: args[5],
        // `withSentinel` 是 paramsApi.getParamFrames 的第 7 个位置参数，
        // 对应后端 `with_sentinel: Option<bool>`（edit_sentinel"未画帧"
        // 位图的开关）。漏映射会让 Tauri 侧永远收不到它，后端不返回
        // edit_sentinel，下游把缺失标志当 false，把"未画"帧物化成显式
        // 电平值（重分析后响度/基线漂移）。与 binary 同一类漏映射。
        ...(args[6] !== undefined ? { withSentinel: args[6] } : {}),
    }),

    set_param_frames: (args) => ({
        trackId: args[0],
        param: args[1],
        startFrame: args[2],
        values: args[3],
        checkpoint: args[4],
        // `present` 是 paramsApi.setParamFrames 的第 6 个位置参数（显式编辑
        // 位图）。漏映射会让后端把整段数组当成"用户改过的每一帧"——
        // 未编辑帧被烘成显式编辑，之后分析更新 / 几何变化都不再跟随基线。
        ...(args[5] !== undefined ? { present: args[5] } : {}),
    }),

    restore_param_frames: (args) => ({
        trackId: args[0],
        param: args[1],
        startFrame: args[2],
        frameCount: args[3],
        checkpoint: args[4],
    }),

    stretch_track_linked_params: (args) => ({
        trackId: args[0],
        mappings: args[1],
        checkpoint: args[2],
    }),

    get_static_param: (args) => ({
        trackId: args[0],
        param: args[1],
    }),

    set_static_param: (args) => ({
        trackId: args[0],
        param: args[1],
        value: args[2],
        checkpoint: args[3],
    }),

    list_directory: (args) => ({
        dirPath: args[0],
        // 条件展开：不传 options 时后端走默认（不列出隐藏项）。
        ...(args[1] !== undefined ? { options: args[1] } : {}),
    }),

    create_directory: (args) => ({ parentDir: args[0], name: args[1] }),

    rename_path: (args) => ({ path: args[0], newName: args[1] }),

    delete_paths: (args) => ({ paths: args[0], permanent: args[1] ?? false }),

    get_audio_file_info: (args) => ({ filePath: args[0] }),

    get_media_audio_streams: (args) => ({ filePath: args[0] }),

    read_audio_preview: (args) => ({
        filePath: args[0],
        ...(args[1] !== undefined ? { maxFrames: args[1] } : {}),
    }),

    voicebank_scan: (args) => ({ directory: args[0] }),
    voicebank_save: (args) => ({
        directory: args[0],
        phraseId: args[1],
        document: args[2],
        expectedLibraryRevision: args[3],
    }),
    voicebank_audio: (args) => ({ path: args[0] }),
    voicebank_import: (args) => ({
        parts: args[0],
        trackId: args[1],
        target: args[2],
        advance: args[3],
        previousClipId: args[4] ?? null,
        advanceTo: args[5] ?? null,
    }),

    search_files_recursive: (args) => ({
        dirPath: args[0],
        query: args[1],
        // 条件展开：老后端不认这个字段，未传时就不要凭空造一个 undefined。
        ...(args[2] !== undefined ? { options: args[2] } : {}),
    }),

    stat_paths: (args) => ({ paths: args[0] }),

    collect_folder_media: (args) => ({
        dirs: args[0],
        ...(args[1] !== undefined ? { options: args[1] } : {}),
    }),

    add_track_tree: (args) => ({ nodes: args[0], insertIndex: args[1] ?? null }),

    transliterate: (args) => ({
        texts: args[0],
        ...(args[1] !== undefined ? { options: args[1] } : {}),
    }),

    get_processor_params: (args) => ({ algo: args[0] }),

    get_midi_tracks: (args) => ({
        midiPath: args[0],
        ...(args[1] != null ? { clipboardGuid: args[1] } : {}),
    }),

    import_midi_to_pitch: (args) => ({
        midiPath: args[0],
        ...(args[1] !== undefined ? { trackIndices: args[1] } : {}),
        ...(args[2] !== undefined ? { selectionRanges: args[2] } : {}),
        ...(args[3] !== undefined ? { fillGaps: args[3] } : {}),
        ...(args[4] !== undefined ? { noteBpmMode: args[4] } : {}),
        ...(args[5] !== undefined ? { specifiedBpm: args[5] } : {}),
        ...(args[6] !== undefined ? { importMidiBpmAsProject: args[6] } : {}),
        ...(args[7] != null ? { clipboardGuid: args[7] } : {}),
        ...(args[8] !== undefined ? { closeLeadingGap: args[8] } : {}),
    }),

    import_midi_as_clip: (args) => ({
        midiPath: args[0],
        ...(args[1] !== undefined ? { trackIndices: args[1] } : {}),
        ...(args[2] !== undefined ? { trackId: args[2] } : {}),
        ...(args[3] !== undefined ? { startSec: args[3] } : {}),
        ...(args[4] !== undefined ? { fillGaps: args[4] } : {}),
        ...(args[5] !== undefined ? { multiTrackMerge: args[5] } : {}),
        ...(args[6] !== undefined ? { noteBpmMode: args[6] } : {}),
        ...(args[7] !== undefined ? { specifiedBpm: args[7] } : {}),
        ...(args[8] !== undefined ? { importMidiBpmAsProject: args[8] } : {}),
        ...(args[9] != null ? { clipboardGuid: args[9] } : {}),
        ...(args[10] !== undefined ? { closeLeadingGap: args[10] } : {}),
        ...(args[11] !== undefined ? { importMidiAsTempoMap: args[11] } : {}),
        ...(args[12] !== undefined ? { importMidiTempo: args[12] } : {}),
        ...(args[13] !== undefined ? { importMidiTimeSignature: args[13] } : {}),
        ...(args[14] !== undefined ? { importMidiKeySignature: args[14] } : {}),
    }),

    import_midi_as_take: (args) => ({
        midiPath: args[0],
        ...(args[1] !== undefined ? { trackIndices: args[1] } : {}),
        ...(args[2] !== undefined ? { trackId: args[2] } : {}),
        ...(args[3] !== undefined ? { startSec: args[3] } : {}),
        ...(args[4] !== undefined ? { multiTrackMerge: args[4] } : {}),
        ...(args[5] !== undefined ? { noteBpmMode: args[5] } : {}),
        ...(args[6] !== undefined ? { specifiedBpm: args[6] } : {}),
        ...(args[7] !== undefined ? { importMidiBpmAsProject: args[7] } : {}),
        ...(args[8] != null ? { clipboardGuid: args[8] } : {}),
        ...(args[9] !== undefined ? { closeLeadingGap: args[9] } : {}),
        ...(args[10] !== undefined ? { midiPitchSource: args[10] } : {}),
    }),

    import_midi_as_host_take: (args) => ({
        midiPath: args[0],
        ...(args[1] !== undefined ? { trackIndices: args[1] } : {}),
        ...(args[2] !== undefined ? { trackId: args[2] } : {}),
        ...(args[3] !== undefined ? { startSec: args[3] } : {}),
        ...(args[4] !== undefined ? { multiTrackMerge: args[4] } : {}),
        ...(args[5] !== undefined ? { noteBpmMode: args[5] } : {}),
        ...(args[6] !== undefined ? { specifiedBpm: args[6] } : {}),
        ...(args[7] !== undefined ? { importMidiBpmAsProject: args[7] } : {}),
        ...(args[8] != null ? { clipboardGuid: args[8] } : {}),
        ...(args[9] !== undefined ? { closeLeadingGap: args[9] } : {}),
        ...(args[10] !== undefined ? { midiPitchSource: args[10] } : {}),
    }),

    read_midi_file_notes: (args) => ({
        path: args[0],
        ...(args[1] !== undefined ? { fallbackBpm: args[1] } : {}),
    }),

    // 拖放伪影只需要摘要：参数与 `read_midi_file_notes` 同形（路径 + 回退速度）。
    read_midi_file_summary: (args) => ({
        path: args[0],
        ...(args[1] != null ? { fallbackBpm: args[1] } : {}),
    }),

    // 整个请求体原样透传：后端收一个 serde 结构。
    bake_midi_pitch_source: (args) => ({ request: args[0] }),

    // 唯一请求形状：clipId / takeId / update / keepIndices / expectedContentHash。
    // keepIndices 与 expectedContentHash 是**顶层字段**，不是 update 的私货 ——
    // 后端只认这一种，避免两套形状各自返回 ok:true。
    set_midi_pitch_source: (args) => ({
        clipId: args[0],
        takeId: args[1] ?? null,
        update: args[2],
        ...(args[3] !== undefined ? { keepIndices: args[3] } : {}),
        ...(args[4] !== undefined ? { expectedContentHash: args[4] } : {}),
    }),

    attach_midi_pitch_source: (args) => {
        /*
         * 取自 MIDI 片段：目标片段 + 源片段 + 源 take + 规则。
         *
         * 【options 必须显式传】后端对缺省值走 `unwrap_or_default()`，省略会把
         * 目标 take 现有的通道掩码与压平方式重置为出厂默认。调用方应先打开设置
         * 窗口，把用户确认的那份 options 一并传来。
         */
        return {
            clipId: args[0],
            sourceClipId: args[1],
            takeId: args[2] ?? null,
            ...(args[3] != null ? { options: args[3] } : {}),
        };
    },

    set_midi_preview: (args) => ({
        clipId: args[0],
        takeId: args[1] ?? null,
        enabled: args[2],
        ...(args[3] !== undefined ? { gainDb: args[3] } : {}),
        ...(args[4] !== undefined ? { timbre: args[4] } : {}),
        ...(args[5] !== undefined ? { polyphony: args[5] } : {}),
        ...(args[6] !== undefined ? { channels: args[6] } : {}),
    }),

    get_midi_take: (args) => ({ clipId: args[0], takeId: args[1] ?? null }),

    edit_midi_take: (args) => ({ clipId: args[0], takeId: args[1] ?? null, patch: args[2] }),
    create_midi_clip: createMidiClipArgs,
    create_midi_item: createMidiClipArgs,

    replace_midi_take: (args) => ({
        clipId: args[0],
        midiPath: args[1],
        trackIndices: args[2],
        ...(args[3] !== undefined ? { noteBpmMode: args[3] } : {}),
        ...(args[4] !== undefined ? { specifiedBpm: args[4] } : {}),
        ...(args[5] !== undefined ? { importMidiBpmAsProject: args[5] } : {}),
        ...(args[6] != null ? { clipboardGuid: args[6] } : {}),
        ...(args[7] !== undefined ? { closeLeadingGap: args[7] } : {}),
        ...(args[8] !== undefined ? { multiTrackMerge: args[8] } : {}),
    }),

    split_midi_clip_tracks: (args) => ({ clipId: args[0], trackIndices: args[1] ?? [] }),

    // 第三个参数 = "只导出这些下标"（省略 / null = 整条）。
    export_midi_take: (args) => ({
        clipId: args[0],
        outputPath: args[1],
        ...(args[2] != null ? { noteIndices: args[2] } : {}),
    }),

    copy_midi_take: (args) => ({ clipId: args[0], takeId: args[1] ?? null }),

    copy_midi_notes: (args) => ({
        clipId: args[0],
        takeId: args[1] ?? null,
        indices: args[2] ?? [],
    }),

    paste_midi_notes: (args) => ({ fallbackBpm: args[0] ?? null }),

    open_host_midi_editor: (args) => ({ clipId: args[0] }),

    replace_midi_host_take: (args) => ({
        clipId: args[0],
        midiPath: args[1],
        trackIndices: args[2],
        ...(args[3] != null ? { clipboardGuid: args[3] } : {}),
        ...(args[4] !== undefined ? { noteBpmMode: args[4] } : {}),
        ...(args[5] !== undefined ? { specifiedBpm: args[5] } : {}),
        ...(args[6] !== undefined ? { importBpmAsProject: args[6] } : {}),
        ...(args[7] !== undefined ? { closeLeadingGap: args[7] } : {}),
    }),

    set_timeline_tempo_map: (args) => ({ tempoMap: args[0] }),

    replace_midi_clip_data: (args) => ({
        clipId: args[0],
        midiPath: args[1],
        ...(args[2] !== undefined ? { trackIndices: args[2] } : {}),
        ...(args[3] !== undefined ? { fillGaps: args[3] } : {}),
        ...(args[4] !== undefined ? { noteBpmMode: args[4] } : {}),
        ...(args[5] !== undefined ? { specifiedBpm: args[5] } : {}),
        ...(args[6] !== undefined ? { importMidiBpmAsProject: args[6] } : {}),
        ...(args[7] != null ? { clipboardGuid: args[7] } : {}),
        ...(args[8] !== undefined ? { closeLeadingGap: args[8] } : {}),
    }),

    save_ui_settings: (args) => args[0] as Record<string, unknown>,
    ui_kv_put: uiKvPutArgs,
    ui_kv_delete: uiKvPutArgs,

    save_auto_backup_settings: (args) => ({ settings: args[0] }),

    save_recording_settings: (args) => ({ settings: args[0] }),

    start_recording: (args) => ({ startSec: args[0] }),

    // 可选 label（语言无关的操作 key）：批量导入等场景给出更准确的名字。
    begin_undo_group: (args) => (args[0] === undefined ? undefined : { label: args[0] }),

    history_seek: (args) => ({ position: args[0] }),

    // 【只接受 ±1 的意图】命令本身不带"目标位置"：目标由后端按当前位置算，
    // 于是"前端算错一步"这类错位不可能发生。
    history_step: (args) => ({ delta: args[0] }),

    // 「边缘拉伸」手势的选区快照：登记到当前那一步历史记录上
    // （撤销/重做时由后端随载荷带回，见 state.rs 的说明）。
    record_param_selection_step: (args) => ({ before: args[0], after: args[1] }),

    set_project_save_undo_history: (args) => ({ enabled: args[0] }),

    end_undo_group: () => undefined,

    clear_render_cache: (args) => ({
        scope: args[0],
        ...(args[1] !== undefined ? { days: args[1] } : {}),
    }),
    get_render_cache_stats: getRenderCacheStatsArgs,
    open_render_cache_dir: getRenderCacheStatsArgs,

    reveal_export_paths: (args) => ({ paths: args[0] }),

    // ── 文件浏览器（系统集成）──
    reveal_paths_in_file_manager: (args) => ({ paths: args[0] }),

    open_path_with_default_app: (args) => ({ path: args[0] }),

    // ── 记事本（附件 / 剪贴板暂存 / 导出）──
    notebook_put_asset: (args) => ({
        assetId: args[0],
        kind: args[1],
        ext: args[2],
        mime: args[3] ?? null,
        dataBase64: args[4],
        meta: args[5] ?? null,
    }),
    notebook_read_asset: notebookReadAssetArgs,
    notebook_remove_asset: notebookReadAssetArgs,

    notebook_read_file_base64: (args) => ({
        path: args[0],
        ...(args[1] !== undefined ? { maxBytes: args[1] } : {}),
    }),

    notebook_write_clipboard_payload: (args) => ({
        payloadBase64: args[0],
        textSummary: args[1] ?? null,
    }),

    notebook_export_document: (args) => ({
        suggestedName: args[0],
        extension: args[1],
        content: args[2],
    }),

    notebook_save_asset_as: (args) => ({
        assetId: args[0],
        suggestedName: args[1] ?? null,
    }),

    export_diagnostics: (args) => ({
        outputPath: args[0],
        ...(args[1] !== undefined ? { frontendSettings: args[1] } : {}),
    }),

    // 保存对话框标题由前端按当前语言传入（与 open_audio_dialog_for_source
    // 的 dialog_title 同一约定）；后端空串时回退系统默认标题。
    pick_diagnostics_output_path: (args) => ({ dialogTitle: args[0] ?? null }),

    export_layout_json: (args) => ({ json: args[0] }),

    export_theme_json: (args) => ({ json: args[0], defaultFileName: args[1] }),

    export_vibrato_presets_json: (args) => ({ json: args[0], defaultFileName: args[1] }),

    log_frontend_error: (args) => ({ message: args[0], detail: args[1] ?? null }),

    // ── Capture（仅插件形态）─────────────────────────────────────────
    // 【为什么带参的两条在这里显式登记】`capture_delete_take` 与
    // `capture_set_options` 是仅有的携带参数的 Capture 命令；其余四条无参，
    // 登记在下方 `NO_ARG_COMMANDS`。不登记就会返回 `__unwired`，前端乐观更新
    // 生效而后端从未收到 —— 这条静默分叉在本仓已发生过三次。
    capture_delete_take: (args) => ({ takeId: args[0] }),

    // 补丁是逐字段的：只传用户改过的键，后端按字段覆盖。
    capture_set_options: (args) => ({ ...(args[0] as Record<string, unknown> | undefined) }),

    // ── 宿主专属快捷键的让路（仅插件形态；见 `services/hostKeyRelay.ts`）─────
    // 【为什么两条都要显式登记】`host_key_relay` 带三个位置参数，
    // `host_key_owned_set` 带一个数组。漏登记会返回 `__unwired` 并直接 throw ——
    // 而这里的失败是**静默**的（用户只看到"按了没反应"），正是本仓反复吃过的那类。
    // 【为什么把修饰位摊平】原生侧按 `{ code, ctrl, shift, alt, meta }` 解析
    // （`host_key_relay/strokes.rs` 的 `Stroke::from_json`）。此前这里把修饰位
    // 包在 `mods` 里，而解析器只读平铺字段 —— 于是**每一个**修饰位都被读成 false。
    // 上一轮只外送裸键，这个错误因此一直不可见；放开组合键之后它会立刻变成
    // 「宿主收到的是没按 Ctrl 的 S」。
    host_key_relay: (args) => ({
        code: args[0],
        action: args[1],
        ...((args[2] ?? {}) as Record<string, unknown>),
    }),

    host_key_owned_set: (args) => ({ strokes: args[0] }),

    // 帮助菜单的四档日志详细程度：唯一的新增带参命令。
    set_log_settings: (args) => ({ verbosity: args[0] }),
    set_gain_preview: setGainPreviewArgs,
    clear_gain_preview: setGainPreviewArgs,

    // ── Commands without arguments ─────────────────────────────────────────
    // Called with an empty argument object (equivalent to no args on the Tauri side).
    // Capture 的无参命令（仅插件形态；见 `capture/commands.rs`）。
    capture_status: noArgs,
    capture_start: noArgs,
    capture_stop: noArgs,
    capture_cancel: noArgs,
    capture_clear: noArgs,
    // 前端就绪握手（无参）。
    mark_frontend_ready: noArgs,
    plugin_get_apply_state: noArgs,
    plugin_health: noArgs,
    // 插件形态页面首句话（仅走 PluginHost 桥，见 App.tsx 的 plugin_ready effect；
    // 后端 protocol::PAGE_READY）。同样无参。
    plugin_ready: noArgs,
    // 插件形态的 UI 就绪信号（无参，见 mount.tsx；后端 client.rs 的
    // plugin_ui_ready 分支）。此前漏登记，靠 invoke 的"零参 __unwired 兜底"
    // 恰好不炸，但违反布线纪律，且带参调用会直接抛 method not wired yet。
    plugin_ui_ready: noArgs,
    host_link_submit: noArgs,
    host_link_release: noArgs,
    // 插件侧的宿主链接命令（仅插件形态；与 `host_link_list/open/refresh` 同名不同通道）。
    host_link_export: noArgs,
    host_link_status: noArgs,
    cancel_background_render: noArgs,
    cancel_export_audio: noArgs,
    // clipboard_kind / has_timeline_clipboard / has_reaper_clipboard /
    // read_system_clipboard_object are registered above with the clipboard family.
    check_source_files_changed: noArgs,
    clear_waveform_cache: noArgs,
    close_window: noArgs,
    consume_startup_project_path: noArgs,
    create_host_track: noArgs,
    get_about_info: noArgs,
    get_mcp_status: noArgs,
    get_mcp_view: noArgs,
    test_mcp_connection: noArgs,
    get_mcp_guide_info: noArgs,
    plugin_mcp_status: noArgs,
    plugin_mcp_enable: noArgs,
    plugin_mcp_disable: noArgs,
    plugin_mcp_test_connection: noArgs,
    plugin_mcp_undo_last_agent_step: noArgs,
    plugin_mcp_guide_info: noArgs,
    plugin_mcp_open_docs: noArgs,
    get_project_meta: noArgs,
    get_auto_backup_settings: noArgs,
    get_dml_adapters: noArgs,
    get_export_audio_defaults: noArgs,
    get_gpu_devices: noArgs,
    get_history_state: noArgs,
    get_log_settings: noArgs,
    get_onnx_diagnostic: noArgs,
    get_onnx_status: noArgs,
    get_pitch_analysis_progress: noArgs,
    get_syllable_analysis_progress: noArgs,
    get_pitch_midi_export_progress: noArgs,
    cancel_pitch_midi_export: noArgs,
    get_playback_state: noArgs,
    get_recording_apps: noArgs,
    get_recording_devices: noArgs,
    get_recording_settings: noArgs,
    get_recording_state: noArgs,
    get_runtime_info: noArgs,
    // 形态剖面（能力表）。前端在挂载之前拉一次，见 `services/surfaceProfileStore.ts`。
    get_surface_profile: noArgs,
    get_timeline_state: noArgs,
    get_ui_settings: noArgs,
    ui_kv_dump: noArgs,
    get_vslib_status: noArgs,
    // 把键盘焦点交还宿主（仅插件形态；无参）。与 host_key_relay 一族同处
    // `editor/webview.rs` 的视图层分发。
    host_key_focus: noArgs,
    import_project_dialog: noArgs,
    load_default_model: noArgs,
    new_project: noArgs,
    notebook_list_assets: noArgs,
    notebook_prune_assets: noArgs,
    notebook_read_clipboard_image: noArgs,
    notebook_read_clipboard_payload: noArgs,
    seal_project_notes_history: noArgs,
    open_audio_dialog: noArgs,
    open_audio_dialog_multi: noArgs,
    open_log_folder: noArgs,
    open_midi_dialog: noArgs,
    pick_output_path: noArgs,
    open_project_dialog: noArgs,
    open_reaper_dialog: noArgs,
    open_vocalshifter_dialog: noArgs,
    pick_directory: noArgs,
    pick_midi_output_path: noArgs,
    ping: noArgs,
    // Called without arguments; they reached the backend only through the old
    // zero-argument fallback for unregistered commands.
    list_projects: noArgs,
    read_midi_clipboard_to_memory: noArgs,
    // 播放从**引擎当前位置**起播：命令本身不再携带起播点（起播点是引擎事实，
    // 见 commands/playback.rs 的 resolve_play_start_sec），因此是无参命令。
    play_original: noArgs,
    run_vocoder_benchmark: noArgs,
    start_background_render: noArgs,
    stop_audio: noArgs,
    stop_recording: noArgs,
    synthesize: noArgs,
} satisfies Record<string, ArgBuilder>;

/** Every command name the frontend may send. */
export type CommandName = keyof typeof COMMANDS;

/** All registered commands, in table order. */
export const COMMAND_NAMES: readonly CommandName[] = Object.keys(COMMANDS) as CommandName[];

/** Commands registered with the no-argument builder. */
export const NO_ARG_COMMANDS: ReadonlySet<CommandName> = new Set(
    COMMAND_NAMES.filter((name) => COMMANDS[name] === noArgs),
);

/** Whether `method` is a registered command. */
export function isCommandName(method: string): method is CommandName {
    return Object.prototype.hasOwnProperty.call(COMMANDS, method);
}

/** Positional → named arguments for `method`; `__unwired` when it is not registered. */
export function buildTauriArgs(method: string, args: readonly unknown[]): BuildArgsResult {
    if (!isCommandName(method)) return { __unwired: true };
    return COMMANDS[method](args);
}
