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

    paramsEpoch: 0,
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
    clipPitchRanges: {},
    clipPitchCurves: {},
    clipFormantStatus: {},
    clipFormantAnalysis: {},

    audioPath: "",
    outputPath: "outputs/webview_synth.wav",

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
    hostAudio: null,
    _latestEditRequestId: null,
    timelineRevision: -1,
    _gestureDepth: 0,
    _gestureKind: null,
    _gestureBaseRevision: -1,
    _deferredSnapshot: null,
};
