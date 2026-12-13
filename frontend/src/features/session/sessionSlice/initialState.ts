// Session 初始状态。拆自 sessionSlice。
import type { SessionState } from "./types";

export const initialState: SessionState = {
    bpm: 120,
    beats: 4,
    projectSec: 30, // 默认 30 秒工程边界
    grid: "1/4",
    tempoMap: null,
    disabledGroupIds: [],
    _silencePreviewRequestId: null,
    silencePreviewSegments: null,
    playbackRenderingActive: false,
    playbackRenderingTarget: null,
    playbackBlockingRenderActive: false,

    paramsEpoch: 0,
    playbackRateVersion: 0,

    playheadSec: 0,
    // 【为什么不是 0】这个字段是"本地最后一次写光标的时刻"（performance.now() 的毫秒数），
    // 停止态采样用它判断"用户刚拖过/刚 seek 过"，300 ms 内不改写光标。初值 0 会让
    // **进程启动后的前 300 ms** 一律被当成"刚写过"：宿主在启动时给的定位被静默丢掉，
    // 而这段窗口恰好是测试与首帧最容易落进去的地方（CI 上这条用例因此稳定失败）。
    // 负无穷表示"从来没有写过"，差值恒为正无穷，判据只在真的写过之后才成立。
    playheadLocalAtMs: Number.NEGATIVE_INFINITY,
    playheadSampledAtMs: 0,
    pendingPlayheadRevealSec: null,
    tracks: [
        {
            id: "track_main",
            name: "Main",
            muted: false,
            solo: false,
            volume: 1,
            // 与后端 TRACK_COLOR_PALETTE[0]（TimelineState::default 的初始
            // Main 轨道色）保持一致：灰色。前端最初始状态（未加载/未新建
            // 工程）必须与"新建工程"看到同一个颜色，否则轨道头缺色回退
            // 会显示成旧版高亮蓝。
            color: "#74787e",

            composeEnabled: false,
            pitchAnalysisAlgo: "nsf_hifigan_onnx",
        },
    ],
    trackMeters: {},
    clips: [],
    // 还没有任何导入在等宿主交付音频（见 SessionState.pendingImports）。
    pendingImports: [],
    selectedTrackId: "track_main",
    selectedClipId: null,
    multiSelectedClipIds: [],
    multiSelectionIntentional: false,
    paramSelectionActive: false,
    selectionContext: null,
    clipPitchRanges: {},
    clipPitchCurves: {},
    clipFormantStatus: {},
    clipFormantAnalysis: {},

    audioPath: "",
    outputPath: "outputs/webview_synth.wav",
    playbackClipId: null,
    playbackAnchorSec: 0,

    runtime: {
        device: "unknown",
        modelLoaded: false,
        audioLoaded: false,
        hasSynthesized: false,
        isPlaying: false,
        playbackWaitingForRender: false,
        playbackTarget: null,
        playbackPositionSec: 0,
        positionAdvancing: false,
        playbackDurationSec: 0,
        hostAuthoritative: false,
        positionAgeMs: null,
        transportSource: "stale",
        lastTransportSeq: 0,
        gpuBackend: "",
    },

    selectedTrackSummary: {
        trackId: null,
        clipCount: 0,
        waveformPreview: [],
        pitchRange: { min: -24, max: 24 },
    },
    project: {
        name: "Untitled",
        lastSaveFormat: "hshp",
        path: null,
        dirty: false,
        recent: [],
        notesMarkdown: "",
        baseScale: "C",
        useCustomScale: false,
        customScale: null,
        beatsPerBar: 4,
        timeSignatureDenominator: 4,
        gridSize: "1/4",
        stretchAlgorithmOverride: null,
        hifiganMelStretchOverride: null,
        saveUndoHistory: true,
    },
    _interactionLockCount: 0,
    _pluginTimelineEpoch: 0,
    _pluginTimelineFetchEpochs: {},
    _pluginClipEditRequests: {},
    _latestHistoryOpRequestId: null,
    historyUndoDepth: 0,
    historyRedoDepth: 0,
    historyRecords: [],
    pendingParamSelectionRestore: null,
    _paramSelectionRestoreSeq: 0,
    hostAudio: null,
    _latestEditRequestId: null,
    timelineRevision: -1,
    _gestureDepth: 0,
    _gestureKind: null,
    _gestureBaseRevision: -1,
    _deferredSnapshot: null,
    _transportEpoch: 0,
    _stopInterruptedPlayback: false,
};
